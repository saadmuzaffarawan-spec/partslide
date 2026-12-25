//! The pages beside the partition map: a folder to another disk, disk health, and the page file.

use super::theme::{self, button, notice, soft, strong};
use super::view::{body, card, footer};
use super::{App, Message, map};
use eframe::egui::{self, Align, Layout, RichText, Stroke, Ui, vec2};
use partslide::layout::human;
use partslide::plan::{DiskInfo, Plan, Step};
use partslide::win::folder::{self, Moved};
use partslide::win::{self, Health};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Page {
    #[default]
    Space,
    Folder,
    Health,
}

pub enum Reply {
    Say(String),
    Folders(Vec<(PathBuf, u64)>, Vec<Moved>),
    Health(Vec<Health>),
    /// `(good, title, text)`
    Done(bool, String, String),
}

#[derive(Default)]
pub struct More {
    task: Option<Receiver<Reply>>,
    /// What the task does right now.
    text: String,
    from: Option<char>,
    to: Option<char>,
    pub folders: Option<Vec<(PathBuf, u64)>>,
    moved: Vec<Moved>,
    path: String,
    sure: bool,
    pub health: Option<Vec<Health>>,
}

impl More {
    pub fn busy(&self) -> bool {
        self.task.is_some()
    }
}

/// A drive with a letter: letter, free bytes, size, disk number.
type Drive = (char, u64, u64, u32);

impl App {
    fn drives(&self) -> Vec<Drive> {
        let all = self.disks.iter().flat_map(|d| d.volumes.iter().map(move |v| (d, v)));
        let mut all: Vec<Drive> = all
            .filter(|(_, (_, v))| v.fs == "NTFS")
            .filter_map(|(d, (id, v))| Some((v.letter?, v.free, d.table.as_ref()?.get(*id)?.len, d.number)))
            .collect();
        all.sort();
        all
    }

    fn task(&mut self, text: &str, job: impl FnOnce(&Sender<Reply>) -> Reply + Send + 'static) {
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let reply = job(&tx);
            let _ = tx.send(reply);
            ctx.request_repaint();
        });
        (self.more.task, self.more.text, self.message) = (Some(rx), text.into(), None);
    }

    pub fn poll_more(&mut self, ctx: &egui::Context) {
        let Some(task) = self.more.task.take() else { return };
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
        if ctx.input(|i| i.viewport().close_requested()) {
            // Folder moves are short; leaving in the middle would leave a second copy behind.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        loop {
            match task.try_recv() {
                Ok(Reply::Say(text)) => self.more.text = text,
                Ok(Reply::Folders(folders, moved)) => {
                    (self.more.folders, self.more.moved) = (Some(folders), moved);
                    return;
                }
                Ok(Reply::Health(health)) => {
                    self.more.health = Some(health);
                    return;
                }
                Ok(Reply::Done(good, title, text)) => {
                    self.message = Some(Message { good, title, text });
                    (self.more.folders, self.more.sure) = (None, false);
                    self.more.path.clear();
                    self.refresh();
                    return;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(_) => return,
            }
        }
        self.more.task = Some(task);
    }

    pub fn tools_menu(&mut self, ui: &mut Ui) {
        ui.add_space(16.0);
        ui.label(strong("Tools", 14.0).color(theme::ON_DEEP));
        for (page, text) in [(Page::Folder, "Use another disk"), (Page::Health, "Disk health")] {
            let fill = if self.page == page { theme::DEEP_LINE } else { theme::DEEP };
            let item = egui::Button::new(strong(text, 15.0).color(theme::PAPER)).fill(fill).stroke(Stroke::NONE);
            if ui.add(item.min_size(vec2(ui.available_width(), 40.0))).clicked() {
                (self.page, self.message) = (page, None);
                if page == Page::Health && self.more.health.is_none() {
                    self.read_health();
                }
            }
        }
    }

    fn busy_card(&self, ui: &mut Ui) {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(&self.more.text);
            });
        });
    }

    /// The drive whose page file is in the way of this plan.
    pub fn paging(&self, disk: &DiskInfo, plan: Option<&Plan>) -> Option<char> {
        let moves = plan?.steps.iter().filter(|s| matches!(s, Step::Move { .. }));
        moves.filter_map(|s| disk.volumes.get(&s.id())?.letter).find(|l| self.page_files.contains(l))
    }

    /// Offers to move the page file, which would otherwise keep the drive in use.
    pub fn page_file(&mut self, ui: &mut Ui, from: char) {
        let disk = self.disks.get(self.disk).map(|d| d.number);
        let others = self.drives().into_iter().filter(|d| d.0 != from);
        let best = others.max_by_key(|d| (Some(d.3) != disk, d.1)).filter(|d| d.1 > 8 << 30);
        let text = format!("Windows keeps its page file on {from}:, so {from}: cannot be moved yet.");
        let Some((to, ..)) = best else {
            return notice(ui, true, &text, "No other drive has room for it.");
        };
        notice(ui, true, &text, &format!("PartSlide can tell Windows to use {to}: instead. That needs one restart."));
        if button(ui, true, true, &format!("Move the page file to {to}:")).clicked() {
            self.message = Some(match win::move_page_file(from, to) {
                Ok(()) => Message {
                    good: true,
                    title: "Now restart the PC".into(),
                    text: format!("Windows uses {to}: for the page file after that. Then open PartSlide again."),
                },
                Err(e) => Message { good: false, title: "Windows did not accept this".into(), text: e.to_string() },
            });
        }
        ui.add_space(8.0);
    }

    /// Shown when a disk has only one drive to choose from.
    pub fn other_disk(&mut self, ui: &mut Ui) {
        let text = "Partitions cannot grow across disks. A folder can move to another disk, though, and that frees the same space.";
        notice(ui, false, "This disk has only one drive", text);
        if button(ui, true, true, "Use another disk").clicked() {
            self.page = Page::Folder;
        }
    }

    pub fn folder(&mut self, ui: &mut Ui) {
        let drives = self.drives();
        if self.more.from.is_none_or(|l| !drives.iter().any(|d| d.0 == l)) {
            self.more.from = drives.iter().min_by_key(|d| d.1 * 100 / d.2.max(1)).map(|d| d.0);
        }
        let from = drives.iter().find(|d| Some(d.0) == self.more.from).copied();
        let fits = |d: &&Drive| Some(d.0) != self.more.from;
        if self.more.to.is_none_or(|l| Some(l) == self.more.from || !drives.iter().any(|d| d.0 == l)) {
            let best = drives.iter().filter(fits).max_by_key(|d| (from.is_some_and(|f| f.3 != d.3), d.1));
            self.more.to = best.map(|d| d.0);
        }
        let path = PathBuf::from(self.more.path.trim().trim_matches('"'));
        let ok = folder::may_move(&path) && self.more.to.is_some();
        footer(ui, |ui| {
            let ready = ok && self.more.sure && !self.more.busy();
            let to = self.more.to.unwrap_or('?');
            if button(ui, ready, true, &format!("Move it to {to}:")).clicked() {
                let path = path.clone();
                self.task("Looking at the folder", move |tx| {
                    match folder::move_out(&path, to, &mut |t| drop(tx.send(Reply::Say(t)))) {
                        Ok(m) => Reply::Done(
                            true,
                            format!("{} is on {to}: now", path.display()),
                            format!("Programs find it in the old place. The files are in {}.", m.folder.display()),
                        ),
                        Err(e) => Reply::Done(false, "The folder was not moved cleanly".into(), e),
                    }
                });
            }
            ui.add_space(8.0);
            ui.add_enabled(ok && !self.more.busy(), egui::Checkbox::new(&mut self.more.sure, "I have a backup of it"));
        });
        body(ui, |ui| {
            self.message(ui);
            ui.label(strong("Use space on another disk", 28.0));
            ui.label("A folder moves to the other disk and a link stays in its place, so programs still find it. The original is deleted only after every file was compared.");
            ui.add_space(8.0);
            if self.more.busy() {
                return self.busy_card(ui);
            }
            ui.horizontal(|ui| {
                let before = self.more.from;
                for (label, value, skip) in
                    [("Free up", &mut self.more.from, None), ("Move to", &mut self.more.to, before)]
                {
                    map::caption(ui, label);
                    let shown = drives.iter().find(|d| Some(d.0) == *value);
                    let name = |d: &Drive| format!("{}:  {} free", d.0, human(d.1));
                    egui::ComboBox::from_id_salt(label)
                        .width(170.0)
                        .selected_text(shown.map_or("-".into(), name))
                        .show_ui(ui, |ui| {
                            for d in drives.iter().filter(|d| Some(d.0) != skip) {
                                ui.selectable_value(value, Some(d.0), name(d));
                            }
                        });
                    ui.add_space(16.0);
                }
                if before != self.more.from {
                    self.more.folders = None;
                }
                let letter = self.more.from;
                if button(ui, letter.is_some(), self.more.folders.is_none(), "Find big folders").clicked()
                    && let Some(letter) = letter
                {
                    let all: Vec<char> = drives.iter().map(|d| d.0).collect();
                    self.task("Adding up folder sizes. A full drive takes a few minutes.", move |_| {
                        let moved = all.into_iter().flat_map(folder::list_moved).collect();
                        Reply::Folders(folder::largest(letter), moved)
                    });
                }
            });
            ui.add_space(8.0);
            if let Some(folders) = &self.more.folders {
                card(ui, |ui| {
                    if folders.is_empty() {
                        ui.label("No folder over 200 MB that could move.");
                    }
                    for (p, size) in folders {
                        let text = p.display().to_string();
                        let chosen = text == self.more.path;
                        ui.horizontal(|ui| {
                            ui.add_sized([80.0, 24.0], egui::Label::new(strong(human(*size), 15.0)));
                            if ui.selectable_label(chosen, &text).clicked() {
                                (self.more.path, self.more.sure) = (text, false);
                            }
                        });
                    }
                });
                ui.add_space(8.0);
            }
            map::caption(ui, "Folder to move. Choose one above or type its path");
            ui.add(egui::TextEdit::singleline(&mut self.more.path).desired_width(f32::INFINITY).margin(vec2(8.0, 8.0)));
            if !self.more.path.is_empty() && !ok {
                ui.label(
                    RichText::new("Windows needs this folder where it is, or the path is not complete.")
                        .color(theme::WARN),
                );
            }
            let mut back = None;
            for m in &self.more.moved {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(format!("{} is in {}", m.link.display(), m.folder.display()));
                    if ui.button("Bring back").clicked() {
                        back = Some(m.clone());
                    }
                });
            }
            if let Some(m) = back {
                self.more.moved.clear();
                self.task("Looking at the folder", move |tx| {
                    match folder::bring_back(&m, &mut |t| drop(tx.send(Reply::Say(t)))) {
                        Ok(()) => Reply::Done(true, format!("{} is back", Path::new(&m.link).display()), String::new()),
                        Err(e) => Reply::Done(false, "The folder was not brought back cleanly".into(), e),
                    }
                });
            }
        });
    }

    fn read_health(&mut self) {
        self.task("Asking the disks", |_| match win::health() {
            Ok(h) => Reply::Health(h),
            Err(e) => Reply::Done(false, "Windows did not answer".into(), e.to_string()),
        });
    }

    pub fn health(&mut self, ui: &mut Ui) {
        footer(ui, |ui| {
            if button(ui, !self.more.busy(), true, "Read again").clicked() {
                self.read_health();
            }
        });
        body(ui, |ui| {
            self.message(ui);
            ui.label(strong("Disk health", 28.0));
            ui.label(
                RichText::new(
                    "What the disks report about themselves. A disk can fail without a warning, so keep backups.",
                )
                .color(theme::SOFT),
            );
            ui.add_space(8.0);
            if self.more.busy() {
                return self.busy_card(ui);
            }
            let mut check = None;
            for h in self.more.health.iter().flatten() {
                let errors = h.read_errors.unwrap_or(0) + h.write_errors.unwrap_or(0);
                let good = h.health == "Healthy" && errors == 0 && h.wear.unwrap_or(0) < 90;
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(strong(format!("Disk {}, {} {}", h.number, h.name.trim(), h.media), 16.0));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (text, color) =
                                if good { ("Looks fine", theme::ACCENT) } else { ("Back up now", theme::WARN) };
                            ui.label(strong(text, 16.0).color(color));
                        });
                    });
                    let or = |v: Option<u64>, unit: &str| v.map_or("not reported".into(), |v| format!("{v}{unit}"));
                    let facts = [
                        ("Windows says", h.health.clone()),
                        ("Temperature", or(h.temperature.filter(|t| *t > 0), " °C")),
                        ("Wear", or(h.wear, "% used up")),
                        ("Powered on", or(h.hours, " hours")),
                        ("Read errors", or(h.read_errors, "")),
                        ("Write errors", or(h.write_errors, "")),
                    ];
                    ui.columns(3, |c| {
                        for (i, (name, value)) in facts.iter().enumerate() {
                            soft(&mut c[i % 3], *name);
                            c[i % 3].label(strong(value, 15.0));
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        for d in self.drives().iter().filter(|d| d.3.to_string() == h.number) {
                            if ui.button(format!("Check {}: for errors", d.0)).clicked() {
                                check = Some(d.0);
                            }
                        }
                    });
                });
                ui.add_space(8.0);
            }
            soft(ui, "The error check can take minutes. Windows repairs small problems while it looks.");
            if let Some(letter) = check {
                self.task(&format!("Checking {letter}: for errors"), move |_| {
                    match win::check_volume(&format!("{letter}:"), true) {
                        Ok(()) => Reply::Done(true, format!("{letter}: has no file system errors"), String::new()),
                        Err(e) => Reply::Done(false, format!("{letter}: needs a repair"), e.to_string()),
                    }
                });
            }
        });
    }
}
