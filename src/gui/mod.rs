mod map;
#[cfg(feature = "record")]
mod record;
mod theme;

use eframe::egui::{self, Button, RichText, Ui};
use partslide::layout::{Guid, MIB, human};
use partslide::mover::{Outcome, Stage};
use partslide::plan::{DiskInfo, MIN_AMOUNT, Plan, Source};
use partslide::win::{self, Access, Event, Job, Runner};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn main() -> eframe::Result {
    let viewport =
        egui::ViewportBuilder::default().with_inner_size([1000.0, 720.0]).with_min_inner_size([760.0, 560.0]);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "PartSlide",
        options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(App::new(cc.egui_ctx.clone())))
        }),
    )
}

/// What the worker thread reports.
#[derive(Default, Clone)]
struct Live {
    step: usize,
    text: String,
    progress: Option<(Stage, u64, u64)>,
    /// When the current stage began, for the time estimate.
    since: Option<Instant>,
}

type Finished = (Runner, Result<Outcome, String>);

struct Work {
    live: Arc<Mutex<Live>>,
    cancel: Arc<AtomicBool>,
    done: Receiver<Finished>,
    steps: Vec<String>,
}

#[derive(Default)]
struct Confirm {
    backup: bool,
    real: bool,
    typed: String,
}

pub struct App {
    ctx: egui::Context,
    elevated: bool,
    scan: Option<Receiver<Vec<DiskInfo>>>,
    disks: Vec<DiskInfo>,
    disk: usize,
    source: Option<Source>,
    receiver: Option<Guid>,
    amount_mb: u64,
    /// Smallest size per partition, asked from Windows in the background.
    minimum: HashMap<Guid, Result<u64, String>>,
    asking: Option<(Guid, Receiver<Result<u64, String>>)>,
    confirm: Option<Confirm>,
    runner: Option<Runner>,
    work: Option<Work>,
    /// Result of the last job: `(good, text)`.
    message: Option<(bool, String)>,
    #[cfg(feature = "record")]
    recorder: record::Recorder,
}

impl App {
    fn new(ctx: egui::Context) -> Self {
        let elevated = win::is_elevated();
        let (runner, message) = match elevated.then(Runner::open) {
            Some(Ok(r)) => (Some(r), None),
            Some(Err(e)) => (None, Some((false, e))),
            None => (None, None),
        };
        let mut app = Self {
            ctx,
            elevated,
            scan: None,
            disks: vec![],
            disk: 0,
            source: None,
            receiver: None,
            amount_mb: 0,
            minimum: HashMap::new(),
            asking: None,
            confirm: None,
            runner,
            work: None,
            message,
            #[cfg(feature = "record")]
            recorder: Default::default(),
        };
        app.refresh();
        app
    }

    fn refresh(&mut self) {
        if !self.elevated {
            return;
        }
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(win::list_disks());
            ctx.request_repaint();
        });
        self.scan = Some(rx);
        (self.source, self.receiver, self.asking) = (None, None, None);
        self.minimum.clear();
    }

    fn poll(&mut self) {
        if let Some(disks) = self.scan.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.disks = disks;
            self.scan = None;
            self.disk = self.disk.min(self.disks.len().saturating_sub(1));
        }
        if let Some((id, answer)) = self.asking.as_ref().and_then(|(id, rx)| Some((*id, rx.try_recv().ok()?))) {
            self.minimum.insert(id, answer);
            self.asking = None;
        }
        if let Some((runner, result)) = self.work.as_ref().and_then(|w| w.done.try_recv().ok()) {
            self.message = Some(match result {
                Ok(Outcome::Done) => (true, "Done. Every step was carried out and checked.".into()),
                Ok(Outcome::Paused) => (true, "Stopped at a safe point. You can finish the job below.".into()),
                Err(e) => (false, e),
            });
            self.runner = Some(runner);
            self.work = None;
            self.refresh();
        }
        // Ask Windows once how far the chosen source can shrink.
        if let Some(Source::Partition(id)) = self.source
            && self.asking.is_none()
            && !self.minimum.contains_key(&id)
            && let Some(disk) = self.disks.get(self.disk)
        {
            let (tx, rx) = channel();
            let (ctx, number) = (self.ctx.clone(), disk.number);
            std::thread::spawn(move || {
                let _ = tx.send(win::min_size(number, id).map_err(|e| e.to_string()));
                ctx.request_repaint();
            });
            self.asking = Some((id, rx));
        }
    }

    /// Hands the runner to a worker thread.
    fn work(
        &mut self,
        steps: Vec<String>,
        job: impl FnOnce(&mut Runner, &AtomicBool, &mut dyn FnMut(Event)) -> Result<Outcome, String> + Send + 'static,
    ) {
        let Some(mut runner) = self.runner.take() else { return };
        let live = Arc::new(Mutex::new(Live::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, done) = channel();
        let (l, c, ctx) = (live.clone(), cancel.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = job(&mut runner, &c, &mut |event| {
                let mut live = l.lock().unwrap_or_else(|e| e.into_inner());
                match event {
                    Event::Step(step, text) => *live = Live { step, text: text.into(), ..Default::default() },
                    Event::Progress(stage, a, b) => {
                        if live.progress.is_none_or(|p| p.0 != stage) {
                            live.since = Some(Instant::now());
                        }
                        live.progress = Some((stage, a, b));
                    }
                }
                ctx.request_repaint();
            });
            let _ = tx.send((runner, result));
            ctx.request_repaint();
        });
        self.message = None;
        self.work = Some(Work { live, cancel, done, steps });
    }

    /// The most the source can give, or why it can give nothing.
    fn most(&self, disk: &DiskInfo) -> Result<u64, String> {
        match self.source {
            None => Err(String::new()),
            Some(Source::Gap(at)) => {
                let gap = disk.table.iter().flat_map(|t| t.gaps()).find(|g| g.0 == at);
                Ok(gap.map_or(0, |g| g.1 - (at.next_multiple_of(MIB) - at)))
            }
            Some(Source::Partition(id)) => match self.minimum.get(&id) {
                None => Err("Asking Windows how much this drive can give…".into()),
                Some(Err(e)) => Err(format!("Windows cannot shrink this drive: {e}")),
                Some(Ok(min)) => {
                    let len = disk.table.as_ref().and_then(|t| t.get(id)).map_or(0, |e| e.len);
                    Ok(len.saturating_sub(*min))
                }
            },
        }
    }
}

fn primary(ui: &mut Ui, enabled: bool, text: &str) -> bool {
    let text = RichText::new(text).family(theme::bold()).color(theme::PAPER);
    let fill = if enabled { theme::ACCENT } else { theme::SOFT };
    ui.add_enabled(enabled, Button::new(text).fill(fill)).clicked()
}

fn title(ui: &mut Ui, text: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(text).size(17.0).family(theme::bold()));
}

fn warn(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).color(theme::WARN));
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll();
        if self.work.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
            // Closing the window in the middle of a job only asks it to stop at a safe point.
            if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if let Some(w) = &self.work {
                    w.cancel.store(true, Ordering::Relaxed);
                }
            }
        }
        #[cfg(feature = "record")]
        record::drive(self, ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::PAPER).inner_margin(28)).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("PartSlide");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let idle = self.elevated && self.work.is_none() && self.scan.is_none();
                        if ui.add_enabled(idle, Button::new("Refresh")).clicked() {
                            self.message = None;
                            self.refresh();
                        }
                    });
                });
                if let Some((good, text)) = &self.message {
                    let color = if *good { theme::ACCENT } else { theme::WARN };
                    egui::Frame::new().stroke(egui::Stroke::new(1.5, color)).corner_radius(3).inner_margin(12).show(
                        ui,
                        |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(text).color(color));
                        },
                    );
                }
                if !self.elevated {
                    self.ask_for_rights(ui);
                } else if self.work.is_some() {
                    self.working(ui);
                } else if let Some(job) = self.runner.as_ref().and_then(|r| r.job.clone()) {
                    self.unfinished(ui, &job);
                } else if self.scan.is_some() {
                    ui.add_space(20.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Reading disks…");
                    });
                } else {
                    self.choose(ui);
                }
            });
        });
    }
}

impl App {
    fn ask_for_rights(&mut self, ui: &mut Ui) {
        ui.add_space(20.0);
        ui.label("Windows only lets administrators look at partitions. PartSlide shows you every step before it changes anything.");
        ui.add_space(8.0);
        if primary(ui, true, "Continue as administrator") {
            match win::relaunch_as_admin() {
                Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                Err(_) => self.message = Some((false, "Windows did not grant administrator rights.".into())),
            }
        }
    }

    fn choose(&mut self, ui: &mut Ui) {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            for (i, d) in self.disks.iter().enumerate() {
                let kind = if d.is_virtual { "virtual disk" } else { &d.model };
                let text = format!("Disk {}: {}, {}", d.number, kind, human(d.len));
                if ui.selectable_label(i == self.disk, text).clicked() && i != self.disk {
                    self.disk = i;
                    (self.source, self.receiver) = (None, None);
                }
            }
        });
        let Some(disk) = self.disks.get(self.disk).cloned() else {
            ui.label("No disks found.");
            return;
        };
        let Some(table) = disk.table.clone() else {
            warn(ui, format!("This disk cannot be changed: {}.", disk.blocked.unwrap_or_default()));
            return;
        };
        let marked: Vec<Guid> = [
            self.receiver,
            match self.source {
                Some(Source::Partition(id)) => Some(id),
                _ => None,
            },
        ]
        .into_iter()
        .flatten()
        .collect();
        ui.add_space(4.0);
        // Clicking the map first picks the drive that needs space, then the one that gives it.
        if let Some(id) = map::show(ui, &disk, &table, &marked, 78.0) {
            if self.receiver.is_none() || self.receiver == Some(id) {
                self.receiver = Some(id);
            } else {
                self.source = Some(Source::Partition(id));
            }
        }
        map::legend(ui);
        if let Some(why) = &disk.blocked {
            warn(ui, format!("This disk cannot be changed: {why}."));
            return;
        }
        ui.add_space(14.0);
        self.sentence(ui, &disk);
        let Some(receiver) = self.receiver else {
            ui.label(
                RichText::new("Click the drive that needs more space, then the one that has space to give.")
                    .color(theme::SOFT),
            );
            return;
        };
        let Some(source) = self.source else { return };
        let most = match self.most(&disk) {
            Ok(most) => most,
            Err(why) => {
                ui.label(RichText::new(why).color(theme::SOFT));
                return;
            }
        };
        let (low, high) = (MIN_AMOUNT / MIB, most / MIB);
        if high < low {
            warn(ui, "There is not enough free space here to give away.");
            return;
        }
        self.amount_mb = self.amount_mb.clamp(low, high);
        let format = |mb: f64, _: std::ops::RangeInclusive<usize>| human(mb as u64 * MIB);
        ui.add(egui::Slider::new(&mut self.amount_mb, low..=high).show_value(false).custom_formatter(format));
        ui.label(RichText::new(format!("Windows allows up to {}.", human(most))).size(13.0).color(theme::SOFT));

        match disk.plan(source, receiver, self.amount_mb * MIB) {
            Err(why) => warn(ui, format!("Not possible: {why}.")),
            Ok(plan) => self.preview(ui, &disk, plan, &marked),
        }
    }

    /// "Give 20 GB from [D:] to [C:]"
    fn sentence(&mut self, ui: &mut Ui, disk: &DiskInfo) {
        let Some(table) = &disk.table else { return };
        let gap_name = |at: u64| {
            let len = table.gaps().iter().find(|g| g.0 == at).map_or(0, |g| g.1);
            format!("unallocated space ({})", human(len))
        };
        let big = |s: &str| RichText::new(s).size(20.0);
        ui.horizontal(|ui| {
            ui.label(big("Give"));
            let amount =
                if self.source.is_some() && self.amount_mb > 0 { human(self.amount_mb * MIB) } else { "space".into() };
            ui.label(big(&amount).family(theme::bold()).color(theme::ACCENT));
            ui.label(big("from"));
            let shown = match self.source {
                Some(Source::Partition(id)) => disk.name_of(id),
                Some(Source::Gap(at)) => gap_name(at),
                None => "choose…".into(),
            };
            egui::ComboBox::from_id_salt("from").selected_text(shown).width(200.0).show_ui(ui, |ui| {
                for e in table.entries.iter().filter(|e| disk.why_not_resize(e).is_none()) {
                    ui.selectable_value(&mut self.source, Some(Source::Partition(e.id)), disk.name_of(e.id));
                }
                for (at, _) in table.gaps().into_iter().filter(|g| g.1 >= MIN_AMOUNT) {
                    ui.selectable_value(&mut self.source, Some(Source::Gap(at)), gap_name(at));
                }
            });
            ui.label(big("to"));
            let shown = self.receiver.map_or("choose…".into(), |id| disk.name_of(id));
            egui::ComboBox::from_id_salt("to").selected_text(shown).width(200.0).show_ui(ui, |ui| {
                for e in table.entries.iter().filter(|e| disk.why_not_resize(e).is_none()) {
                    ui.selectable_value(&mut self.receiver, Some(e.id), disk.name_of(e.id));
                }
            });
        });
    }

    fn preview(&mut self, ui: &mut Ui, disk: &DiskInfo, plan: Plan, marked: &[Guid]) {
        title(ui, "After");
        if let Some(last) = plan.tables.last() {
            map::show(ui, disk, last, marked, 78.0);
        }
        title(ui, "What will happen");
        let steps = disk.describe(&plan);
        for (i, line) in steps.iter().enumerate() {
            ui.label(format!("{}.  {line}", i + 1));
        }
        ui.label(
            RichText::new(
                "Drives that are resized or moved are checked first. A moved drive is offline until its move ends.",
            )
            .size(13.0)
            .color(theme::SOFT),
        );
        ui.add_space(8.0);
        if primary(ui, self.confirm.is_none(), "Review and start…") {
            self.confirm = Some(Confirm::default());
        }
        let Some(mut confirm) = self.confirm.take() else { return };
        let mut keep = true;
        let mut start = false;
        egui::Modal::new(egui::Id::unique("confirm")).show(ui.ctx(), |ui| {
            ui.set_width(520.0);
            title(ui, "Start changing this disk?");
            ui.label("PartSlide is early software. If the power fails, open it again and it finishes the job, but no program can protect you from a failing disk.");
            ui.checkbox(&mut confirm.backup, "I have a backup of everything important on this disk");
            if !disk.is_virtual {
                ui.checkbox(&mut confirm.real, "This is a real disk, not a VHD file. I accept the risk");
            }
            ui.horizontal(|ui| {
                ui.label("Type MOVE to confirm:");
                ui.add(egui::TextEdit::singleline(&mut confirm.typed).desired_width(120.0));
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ready = confirm.backup && (disk.is_virtual || confirm.real) && confirm.typed.trim() == "MOVE";
                start = primary(ui, ready, "Start");
                keep = !ui.button("Cancel").clicked();
            });
        });
        #[cfg(feature = "record")]
        {
            start |= std::mem::take(&mut self.recorder.press_start);
        }
        if start {
            let access = if confirm.real { Access::AnyDisk } else { Access::VirtualOnly };
            let disk = disk.clone();
            self.work(steps, move |runner, cancel, event| runner.start(&disk, plan, access, cancel, event));
        } else if keep {
            self.confirm = Some(confirm);
        }
    }

    fn working(&mut self, ui: &mut Ui) {
        let Some(work) = &self.work else { return };
        let live = work.live.lock().unwrap_or_else(|e| e.into_inner()).clone();
        title(ui, "Working");
        for (i, line) in work.steps.iter().enumerate() {
            let (mark, color) = match i.cmp(&live.step) {
                std::cmp::Ordering::Less => ("done", theme::SOFT),
                std::cmp::Ordering::Equal => ("now", theme::ACCENT),
                std::cmp::Ordering::Greater => ("", theme::INK),
            };
            ui.horizontal(|ui| {
                ui.add_sized([44.0, 20.0], egui::Label::new(RichText::new(mark).family(theme::bold()).color(color)));
                ui.label(RichText::new(line).color(color));
            });
        }
        ui.add_space(12.0);
        match live.progress {
            Some((stage, done, total)) => {
                let what = match stage {
                    Stage::Checking => "Reading every sector once before anything is moved",
                    Stage::Copying => "Copying, each part is read back and compared",
                };
                ui.label(what);
                let share = done as f32 / total.max(1) as f32;
                ui.add(egui::ProgressBar::new(share).fill(theme::BLOCK).corner_radius(3).text(format!(
                    "{} of {}",
                    human(done),
                    human(total)
                )));
                if let Some(since) = live.since
                    && share > 0.03
                {
                    let left = since.elapsed().as_secs_f32() * (1.0 - share) / share;
                    ui.label(
                        RichText::new(format!("about {} left in this part", time(left))).size(13.0).color(theme::SOFT),
                    );
                }
            }
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(&live.text);
                });
            }
        }
        ui.add_space(12.0);
        if work.cancel.load(Ordering::Relaxed) {
            ui.label("Stopping at the next safe point…");
        } else if ui.button("Stop at the next safe point").clicked() {
            work.cancel.store(true, Ordering::Relaxed);
        }
        ui.label(
            RichText::new("Leave the PC on and plugged in. If it is interrupted anyway, start PartSlide again.")
                .size(13.0)
                .color(theme::SOFT),
        );
    }

    fn unfinished(&mut self, ui: &mut Ui, job: &Job) {
        title(ui, "An earlier job is not finished");
        ui.label("The drive being moved stays offline until the job is finished. Your data is safe in the meantime; do not format or delete anything on this disk.");
        for (i, line) in job.text.iter().enumerate() {
            let state = if i < job.at { "done" } else { "open" };
            ui.label(format!("{}.  {line}  ({state})", i + 1));
        }
        if let Some(mv) = &job.moving {
            ui.label(format!("{} of {} are already in the new place.", human(mv.done), human(mv.from.len)));
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if primary(ui, true, "Finish the job") {
                self.work(job.text.clone(), move |runner, cancel, event| runner.resume(cancel, event));
            } else if job.can_undo() && ui.button("Go back").clicked() {
                self.work(job.text.clone(), move |runner, _, event| runner.undo(event));
            }
        });
        if job.can_undo() {
            ui.label(
                RichText::new("Go back returns the drive to where it was. Steps marked done stay done.")
                    .size(13.0)
                    .color(theme::SOFT),
            );
        }
    }
}

fn time(secs: f32) -> String {
    match secs as u64 {
        s @ 0..=89 => format!("{s} seconds"),
        s @ 90..=5400 => format!("{} minutes", s.div_ceil(60)),
        s => format!("{:.1} hours", s as f32 / 3600.0),
    }
}
