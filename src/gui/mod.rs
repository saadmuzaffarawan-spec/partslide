mod map;
mod more;
#[cfg(feature = "record")]
mod record;
mod theme;
mod view;

use eframe::egui::{self, Ui};
use partslide::layout::{Guid, MIB, TYPE_BASIC};
use partslide::mover::{Outcome, Stage};
use partslide::plan::{DiskInfo, MIN_AMOUNT, Source};
use partslide::win::{self, Event, Runner};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub fn main() -> eframe::Result {
    let viewport =
        egui::ViewportBuilder::default().with_inner_size([1000.0, 720.0]).with_min_inner_size([760.0, 560.0]);
    // Sample screens are drawn where nobody sees them.
    #[cfg(feature = "record")]
    let viewport = if std::env::var_os("PARTSLIDE_SAMPLE").is_some() {
        viewport.with_position([-6000.0, -6000.0]).with_active(false).with_taskbar(false)
    } else {
        viewport
    };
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

/// Free space of the receiving drive before the job, to tell the result afterwards.
#[derive(Clone)]
struct Goal {
    id: Guid,
    name: String,
    before: u64,
}

struct Message {
    good: bool,
    title: String,
    text: String,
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
    scan: Option<Receiver<(Vec<DiskInfo>, Vec<char>)>>,
    /// Drives whose page file is in use.
    page_files: Vec<char>,
    page: more::Page,
    more: more::More,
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
    message: Option<Message>,
    goal: Option<Goal>,
    #[cfg(feature = "record")]
    recorder: record::Recorder,
}

impl App {
    fn new(ctx: egui::Context) -> Self {
        let elevated = win::is_elevated();
        let (runner, message) = match elevated.then(Runner::open) {
            Some(Ok(r)) => (Some(r), None),
            Some(Err(e)) => {
                (None, Some(Message { good: false, title: "PartSlide cannot start a job".into(), text: e }))
            }
            None => (None, None),
        };
        let mut app = Self {
            ctx,
            elevated,
            scan: None,
            page_files: vec![],
            page: Default::default(),
            more: Default::default(),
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
            goal: None,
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
            let _ = tx.send((win::list_disks(), win::page_files()));
            ctx.request_repaint();
        });
        self.scan = Some(rx);
        (self.source, self.receiver, self.asking) = (None, None, None);
        self.minimum.clear();
    }

    /// Starts with a choice that makes sense: more room for Windows (or the fullest drive) from the
    /// drive with the most free space. Everything can be changed, and nothing happens by itself.
    fn suggest(&mut self) {
        let has_goal = |d: &DiskInfo| self.goal.as_ref().is_some_and(|g| d.volumes.contains_key(&g.id));
        let best = self.disks.iter().position(has_goal).or_else(|| self.disks.iter().position(DiskInfo::has_windows));
        self.disk = best.unwrap_or(0);
        self.choose_disk(self.disk);
        if let Some(goal) = &self.goal
            && let Some(message) = self.message.as_mut().filter(|m| m.good && m.title == "Done")
            && let Some(v) = self.disks.get(self.disk).and_then(|d| d.volumes.get(&goal.id))
        {
            let (now, before) = (partslide::layout::human(v.free), partslide::layout::human(goal.before));
            message.title = format!("{} now has {now} free", goal.name);
            message.text = format!("It had {before} before. Every step was carried out and checked.");
            // Suggesting the next move now would only undo this one.
            (self.source, self.receiver) = (None, None);
        }
    }

    fn choose_disk(&mut self, index: usize) {
        self.disk = index;
        (self.source, self.receiver, self.amount_mb, self.asking) = (None, None, 0, None);
        let Some(disk) = self.disks.get(index).filter(|d| d.blocked.is_none()) else { return };
        let Some(table) = &disk.table else { return };
        let usable = |e: &&partslide::layout::Entry| e.kind == TYPE_BASIC && disk.why_not_resize(e).is_none();
        let free = |id: Guid| disk.volumes.get(&id).map_or(0, |v| v.free);
        let windows = table.entries.iter().filter(usable).find(|e| disk.volumes.get(&e.id).is_some_and(|v| v.windows));
        let fullest = table.entries.iter().filter(usable).min_by_key(|e| free(e.id) / (e.len >> 10).max(1));
        self.receiver = windows.or(fullest).map(|e| e.id);
        let others = table.entries.iter().filter(usable).filter(|e| Some(e.id) != self.receiver);
        let givers = others.map(|e| (free(e.id), Source::Partition(e.id)));
        let gaps = table.gaps().into_iter().map(|(at, len)| (len, Source::Gap(at)));
        self.source = givers.chain(gaps).max_by_key(|g| g.0).filter(|g| g.0 >= MIN_AMOUNT).map(|g| g.1);
    }

    fn poll(&mut self) {
        if let Some((disks, page_files)) = self.scan.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.disks = disks;
            self.page_files = page_files;
            self.scan = None;
            self.suggest();
        }
        if let Some((id, answer)) = self.asking.as_ref().and_then(|(id, rx)| Some((*id, rx.try_recv().ok()?))) {
            self.minimum.insert(id, answer);
            self.asking = None;
        }
        if let Some((runner, result)) = self.work.as_ref().and_then(|w| w.done.try_recv().ok()) {
            let (good, title, text) = match result {
                Ok(Outcome::Done) => (true, "Done", String::new()),
                Ok(Outcome::Paused) => (true, "Stopped at a safe point", "Finish the job when it suits you.".into()),
                Err(e) => (false, "The job stopped", format!("{e}.")),
            };
            self.message = Some(Message { good, title: title.into(), text });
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
                None => Err("Asking Windows how much this drive can give...".into()),
                Some(Err(e)) => Err(format!("Windows cannot shrink this drive: {e}")),
                Some(Ok(min)) => {
                    let len = disk.table.as_ref().and_then(|t| t.get(id)).map_or(0, |e| e.len);
                    Ok(len.saturating_sub(*min))
                }
            },
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll();
        self.poll_more(ctx);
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
        self.view(ui);
    }
}
