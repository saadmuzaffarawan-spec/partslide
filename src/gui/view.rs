//! The screens. Each has one purpose and one main button, which is always at the bottom right.

use super::map::{self, Marks};
use super::theme::{self, button, notice, soft, strong};
use super::{App, Confirm, Goal, Message};
use eframe::egui::{self, Align, Color32, Frame, Layout, Margin, Panel, Pos2, RichText, Sense, Stroke, Ui, vec2};
use partslide::layout::{Guid, MIB, human};
use partslide::mover::Stage;
use partslide::plan::{DiskInfo, MIN_AMOUNT, Plan, Source, Step};
use partslide::win::{self, Access, Job};
use std::cmp::Ordering;
use std::sync::atomic::Ordering::Relaxed;

pub fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new().fill(theme::PAPER).stroke(Stroke::new(1.0, theme::LINE)).corner_radius(4).inner_margin(16).show(
        ui,
        |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        },
    );
}

/// The strip at the bottom with the main button. `add` runs right to left.
pub fn footer(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let frame = Frame::new().fill(theme::PAPER).inner_margin(Margin::symmetric(32, 14));
    Panel::bottom("footer").exact_size(68.0).resizable(false).frame(frame).show(ui, |ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), add);
    });
}

pub fn body(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let frame = Frame::new().fill(theme::PAGE).inner_margin(Margin { left: 32, right: 32, top: 16, bottom: 8 });
    egui::CentralPanel::default().frame(frame).show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, add);
    });
}

impl App {
    pub fn view(&mut self, ui: &mut Ui) {
        self.sidebar(ui);
        if !self.elevated {
            self.welcome(ui);
        } else if self.work.is_some() {
            self.working(ui);
        } else if let Some(job) = self.runner.as_ref().and_then(|r| r.job.clone()) {
            self.unfinished(ui, &job);
        } else if self.scan.is_some() {
            body(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading disks...");
                });
            });
        } else {
            match self.page {
                super::more::Page::Space => self.choose(ui),
                super::more::Page::Folder => self.folder(ui),
                super::more::Page::Health => self.health(ui),
            }
        }
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        let idle = self.elevated
            && self.work.is_none()
            && !self.more.busy()
            && self.runner.as_ref().is_none_or(|r| r.job.is_none());
        let frame = Frame::new().fill(theme::DEEP).inner_margin(16);
        Panel::left("disks").exact_size(236.0).resizable(false).show_separator_line(false).frame(frame).show(
            ui,
            |ui| {
                ui.add_space(8.0);
                ui.label(strong("PartSlide", 24.0).color(theme::PAPER));
                ui.add_space(24.0);
                if self.elevated && !self.disks.is_empty() {
                    ui.label(strong("Disks", 14.0).color(theme::ON_DEEP));
                }
                let mut chosen = None;
                for (i, d) in self.disks.iter().enumerate() {
                    let selected = i == self.disk && self.page == super::more::Page::Space;
                    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 60.0), Sense::click());
                    let lit = selected || (idle && response.hovered());
                    ui.painter().rect_filled(rect, 4, if lit { theme::DEEP_LINE } else { theme::DEEP });
                    if selected {
                        let mut edge = rect;
                        edge.set_width(4.0);
                        ui.painter().rect_filled(edge, 2, theme::USED);
                    }
                    if response.has_focus() {
                        ui.painter().rect_stroke(rect, 4, Stroke::new(2.0, theme::PAPER), egui::StrokeKind::Inside);
                    }
                    let state = if d.blocked.is_some() { ", view only" } else { "" };
                    let model = if d.is_virtual { "Virtual disk" } else { &d.model };
                    let lines = [
                        (strong(format!("Disk {}, {}", d.number, human(d.len)), 15.0).color(theme::PAPER), 10.0),
                        (RichText::new(format!("{model}{state}")).size(13.0).color(theme::ON_DEEP), 32.0),
                    ];
                    for (text, y) in lines {
                        let at = egui::Rect::from_min_size(rect.min + vec2(16.0, y), vec2(rect.width() - 24.0, 20.0));
                        let mut line =
                            ui.new_child(egui::UiBuilder::new().max_rect(at).layout(Layout::left_to_right(Align::Min)));
                        line.add(egui::Label::new(text).truncate().selectable(false));
                    }
                    if idle && response.clicked() && !selected {
                        chosen = Some(i);
                    }
                }
                if let Some(i) = chosen {
                    self.page = super::more::Page::Space;
                    self.choose_disk(i);
                    self.message = None;
                }
                if idle {
                    self.tools_menu(ui);
                }
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.add_space(4.0);
                    if idle && self.scan.is_none() {
                        let text = RichText::new("Read disks again").color(theme::PAPER);
                        let again = egui::Button::new(text).fill(theme::DEEP).stroke(Stroke::new(1.0, theme::ON_DEEP));
                        if ui.add(again).clicked() {
                            self.message = None;
                            self.goal = None;
                            self.refresh();
                        }
                    }
                });
            },
        );
    }

    pub fn message(&self, ui: &mut Ui) {
        if let Some(Message { good, title, text }) = &self.message {
            notice(ui, !good, title, text);
            ui.add_space(8.0);
        }
    }

    fn welcome(&mut self, ui: &mut Ui) {
        footer(ui, |ui| {
            if button(ui, true, true, "Continue as administrator").clicked() {
                match win::relaunch_as_admin() {
                    Ok(()) => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(_) => {
                        let (title, text) = ("Windows did not grant administrator rights".into(), String::new());
                        self.message = Some(Message { good: false, title, text });
                    }
                }
            }
        });
        body(ui, |ui| {
            self.message(ui);
            ui.label(strong("Give a full drive more room", 28.0));
            ui.add_space(4.0);
            ui.set_max_width(560.0);
            ui.label("PartSlide takes free space from one partition and adds it to another on the same disk. If something is in between, it moves that too.");
            ui.add_space(16.0);
            let lines = [
                ("You see the result first", "Nothing changes until you have read the plan and confirmed it."),
                ("Interruptions are planned for", "After a power cut or crash, open PartSlide again to finish."),
                ("Back up anyway", "This is early software, and no program can protect you from a failing disk."),
            ];
            for (title, text) in lines {
                ui.label(strong(title, 16.0));
                ui.label(RichText::new(text).color(theme::SOFT));
                ui.add_space(8.0);
            }
            ui.add_space(8.0);
            soft(ui, "Windows lets only administrators look at partitions, so it asks for your permission next.");
        });
    }

    fn choose(&mut self, ui: &mut Ui) {
        let Some(disk) = self.disks.get(self.disk).cloned() else {
            return body(ui, |ui| {
                ui.label("No disks found.");
            });
        };
        let most = self.most(&disk);
        let (low, high) = (MIN_AMOUNT / MIB, most.as_ref().map_or(0, |m| m / MIB));
        if high >= low {
            // Start in the middle: enough to matter, and the giving drive keeps room as well.
            self.amount_mb =
                if self.amount_mb == 0 { round(high / 2).max(low) } else { self.amount_mb.clamp(low, high) };
        }
        let plan = match (self.source, self.receiver, disk.blocked.is_none()) {
            (Some(source), Some(to), true) if high >= low => Some(disk.plan(source, to, self.amount_mb * MIB)),
            _ => None,
        };
        let paging = self.paging(&disk, plan.as_ref().and_then(|p| p.as_ref().ok()));
        let ready = matches!(plan, Some(Ok(_))) && paging.is_none();
        footer(ui, |ui| {
            if button(ui, ready, true, "Review and start").clicked() {
                self.confirm = Some(Confirm::default());
            }
            if let Some(Ok(plan)) = &plan {
                ui.add_space(8.0);
                soft(ui, duration(plan));
            }
        });
        body(ui, |ui| {
            self.message(ui);
            self.headline(ui, &disk, plan.as_ref().and_then(|p| p.as_ref().ok()));
            ui.add_space(4.0);
            if let Some(letter) = paging {
                self.page_file(ui, letter);
            }
            let Some(table) = &disk.table else {
                return notice(
                    ui,
                    true,
                    "This disk cannot be changed",
                    &sentence(disk.blocked.as_deref().unwrap_or_default()),
                );
            };
            let marks = Marks { to: self.receiver, from: self.source, gained: 0 };
            ui.horizontal(|ui| {
                map::caption(ui, "Now");
                ui.add_space(16.0);
                map::legend(ui);
            });
            if let Some(id) = map::show(ui, &disk, table, marks).clicked
                && table.get(id).is_some_and(|e| disk.why_not_resize(e).is_none())
            {
                self.pick(id);
            }
            if let Some(Ok(plan)) = &plan
                && let Some(last) = plan.tables.last()
            {
                ui.add_space(4.0);
                map::caption(ui, "After, drag it to change the amount");
                let answer = map::show(ui, &disk, last, Marks { gained: plan.amount, ..marks });
                self.drag(table, answer.drag, answer.scale, low, high);
            }
            ui.add_space(4.0);
            if let Some(why) = &disk.blocked {
                return notice(ui, true, "This disk cannot be changed", &sentence(why));
            }
            self.controls(ui, &disk, low, high);
            ui.add_space(4.0);
            match (&plan, &most) {
                (Some(Ok(plan)), _) => steps(ui, &disk, plan),
                (Some(Err(why)), _) => notice(ui, true, "This does not work", &sentence(why)),
                (None, Err(why)) if !why.is_empty() => {
                    ui.label(RichText::new(why).color(theme::SOFT));
                }
                (None, Ok(_)) => {
                    notice(ui, true, "There is no space to give away here", "Choose another drive to take it from.")
                }
                _ if table.entries.iter().filter(|e| disk.why_not_resize(e).is_none()).count() < 2 => {
                    self.other_disk(ui)
                }
                _ => soft(ui, "Choose a drive that needs space and one that has some."),
            }
        });
        if let Some(Ok(plan)) = plan {
            self.confirm(ui, &disk, plan);
        }
    }

    /// The result in one line, the largest text on the screen.
    fn headline(&self, ui: &mut Ui, disk: &DiskInfo, plan: Option<&Plan>) {
        let free = self.receiver.and_then(|id| disk.volumes.get(&id)).map(|v| v.free);
        match (self.receiver, free, plan) {
            (Some(id), Some(free), Some(plan)) => {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(strong(format!("{} gets", disk.name_of(id)), 28.0));
                    ui.label(strong(human(plan.amount), 28.0).color(theme::ACCENT));
                    ui.label(strong("more room", 28.0));
                });
                let text = format!("Free space there goes from {} to {}.", human(free), human(free + plan.amount));
                ui.label(RichText::new(text).size(16.0).color(theme::SOFT));
            }
            _ => {
                ui.label(strong("Give a drive more room", 28.0));
                ui.label(RichText::new("Both drives have to be on the same disk.").size(16.0).color(theme::SOFT));
            }
        }
    }

    /// A click on the map: the first pick receives, another one gives.
    fn pick(&mut self, id: Guid) {
        if self.receiver.is_none() || self.source == Some(Source::Partition(id)) {
            // Clicking the giving drive swaps the two.
            self.source = self.receiver.filter(|r| *r != id).map(Source::Partition);
            self.receiver = Some(id);
        } else if self.receiver != Some(id) {
            self.source = Some(Source::Partition(id));
        }
        self.amount_mb = 0;
    }

    fn drag(&mut self, table: &partslide::layout::Table, points: f32, scale: f64, low: u64, high: u64) {
        let start = |id: Guid| table.get(id).map_or(0, |e| e.start);
        let from = match self.source {
            Some(Source::Partition(id)) => start(id),
            Some(Source::Gap(at)) => at,
            None => return,
        };
        // The edge between the two drives moves away from the receiving one.
        let sign = if self.receiver.map_or(0, start) < from { 1.0 } else { -1.0 };
        let change = f64::from(points) * scale * sign / MIB as f64;
        if points != 0.0 {
            self.amount_mb = ((self.amount_mb as f64 + change).max(0.0) as u64).clamp(low, high.max(low));
        }
    }

    fn controls(&mut self, ui: &mut Ui, disk: &DiskInfo, low: u64, high: u64) {
        let Some(table) = &disk.table else { return };
        let gap_name = |at: u64| {
            let len = table.gaps().iter().find(|g| g.0 == at).map_or(0, |g| g.1);
            format!("Unallocated, {}", human(len))
        };
        let usable = || table.entries.iter().filter(|e| disk.why_not_resize(e).is_none());
        let before = (self.source, self.receiver);
        ui.columns(3, |columns| {
            card(&mut columns[0], |ui| {
                map::caption(ui, "Take from");
                let shown = match self.source {
                    Some(Source::Partition(id)) => disk.name_of(id),
                    Some(Source::Gap(at)) => gap_name(at),
                    None => "Choose a drive".into(),
                };
                egui::ComboBox::from_id_salt("from")
                    .selected_text(strong(shown, 16.0))
                    .width(ui.available_width())
                    .truncate()
                    .show_ui(ui, |ui| {
                        for e in usable().filter(|e| Some(e.id) != self.receiver) {
                            ui.selectable_value(&mut self.source, Some(Source::Partition(e.id)), disk.name_of(e.id));
                        }
                        for (at, _) in table.gaps().into_iter().filter(|g| g.1 >= MIN_AMOUNT) {
                            ui.selectable_value(&mut self.source, Some(Source::Gap(at)), gap_name(at));
                        }
                    });
                match self.source {
                    Some(Source::Partition(id)) => usage(ui, disk, id),
                    Some(Source::Gap(_)) => soft(ui, "Space that belongs to no drive"),
                    None => {}
                }
            });
            card(&mut columns[1], |ui| {
                map::caption(ui, "Add to");
                let shown = self.receiver.map_or("Choose a drive".into(), |id| disk.name_of(id));
                egui::ComboBox::from_id_salt("to")
                    .selected_text(strong(shown, 16.0))
                    .width(ui.available_width())
                    .truncate()
                    .show_ui(ui, |ui| {
                        for e in usable().filter(|e| Some(Source::Partition(e.id)) != self.source) {
                            ui.selectable_value(&mut self.receiver, Some(e.id), disk.name_of(e.id));
                        }
                    });
                if let Some(id) = self.receiver {
                    usage(ui, disk, id);
                }
            });
            card(&mut columns[2], |ui| {
                map::caption(ui, "Amount");
                ui.add_enabled_ui(high >= low, |ui| {
                    let mut gb = self.amount_mb as f64 / 1024.0;
                    let range = low as f64 / 1024.0..=(high.max(low)) as f64 / 1024.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().button_padding.x = 8.0;
                        let value = egui::DragValue::new(&mut gb)
                            .range(range.clone())
                            .speed(0.05)
                            .max_decimals(1)
                            .suffix(" GB");
                        ui.add_sized([76.0, 32.0], value);
                        for (text, part) in [("Half", 2), ("All", 1)] {
                            if ui.add(egui::Button::new(text).min_size(vec2(40.0, 32.0))).clicked() {
                                gb = round(high / part) as f64 / 1024.0;
                            }
                        }
                    });
                    ui.spacing_mut().slider_width = ui.available_width();
                    ui.add(egui::Slider::new(&mut gb, range).show_value(false));
                    if high >= low {
                        self.amount_mb = (gb * 1024.0).round() as u64;
                    }
                });
                soft(ui, if high >= low { format!("Up to {}", human(high * MIB)) } else { " ".into() });
            });
        });
        if before != (self.source, self.receiver) {
            self.amount_mb = 0;
        }
    }

    fn confirm(&mut self, ui: &mut Ui, disk: &DiskInfo, plan: Plan) {
        let Some(mut confirm) = self.confirm.take() else { return };
        let (Some(to), text) = (self.receiver, disk.describe(&plan)) else { return };
        let moved: Vec<String> =
            plan.steps.iter().filter(|s| matches!(s, Step::Move { .. })).map(|s| disk.name_of(s.id())).collect();
        let (mut keep, mut start) = (true, false);
        let modal = egui::Modal::new(egui::Id::unique("confirm"))
            .frame(Frame::new().fill(theme::PAPER).corner_radius(8).inner_margin(24))
            .show(ui.ctx(), |ui| {
                ui.set_width(520.0);
                ui.label(strong(format!("Give {} to {}?", human(plan.amount), disk.name_of(to)), 20.0));
                if !moved.is_empty() {
                    let it = if moved.len() == 1 { "it is" } else { "they are" };
                    ui.label(format!("{} will be offline while {it} moved. {}", moved.join(" and "), duration(&plan)));
                }
                ui.label("PartSlide is early software. If the PC loses power, open it again and it finishes the job, but it cannot protect you from a failing disk.");
                ui.add_space(8.0);
                let normal = ui.visuals().widgets.inactive;
                let unchecked = &mut ui.visuals_mut().widgets.inactive;
                (unchecked.bg_fill, unchecked.bg_stroke) = (theme::PAPER, Stroke::new(1.5, theme::SOFT));
                ui.checkbox(&mut confirm.backup, "I have a backup of what matters on this disk");
                if !disk.is_virtual {
                    ui.checkbox(&mut confirm.real, "This is a real disk, not a VHD file. I accept the risk");
                }
                ui.horizontal(|ui| {
                    ui.label("Type MOVE to confirm");
                    ui.add(egui::TextEdit::singleline(&mut confirm.typed).desired_width(120.0).margin(vec2(8.0, 8.0)));
                });
                ui.visuals_mut().widgets.inactive = normal;
                ui.add_space(8.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let ready = confirm.backup && (disk.is_virtual || confirm.real) && confirm.typed.trim() == "MOVE";
                    start = button(ui, ready, true, &format!("Give {}", human(plan.amount))).clicked();
                    keep = !button(ui, true, false, "Change nothing").clicked();
                });
            });
        keep &= !modal.should_close();
        #[cfg(feature = "record")]
        {
            start |= std::mem::take(&mut self.recorder.press_start);
        }
        if start {
            let access = if confirm.real { Access::AnyDisk } else { Access::VirtualOnly };
            let before = disk.volumes.get(&to).map_or(0, |v| v.free);
            self.goal = Some(Goal { id: to, name: disk.name_of(to), before });
            let disk = disk.clone();
            self.work(text, move |runner, cancel, event| runner.start(&disk, plan, access, cancel, event));
        } else if keep {
            self.confirm = Some(confirm);
        }
    }

    fn working(&mut self, ui: &mut Ui) {
        let Some(work) = &self.work else { return };
        let live = work.live.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let stopping = work.cancel.load(Relaxed);
        footer(ui, |ui| {
            let text = if stopping { "Stopping..." } else { "Stop at a safe point" };
            if button(ui, !stopping, false, text).clicked() {
                work.cancel.store(true, Relaxed);
            }
            ui.add_space(8.0);
            soft(ui, "Keep the PC on and plugged in. You can use the other drives.");
        });
        body(ui, |ui| {
            let count = work.steps.len();
            let title = match &self.goal {
                Some(goal) => format!("Making room on {}", goal.name),
                None => "Finishing the job".into(),
            };
            ui.label(strong(title, 28.0));
            let waiting = live.step == 0 && live.text.starts_with("Checking");
            let at = match live.step {
                _ if waiting => "Checking the drives before anything is changed".into(),
                step if step >= count => "All steps are done, one last check".into(),
                step => format!("Step {} of {count}", step + 1),
            };
            ui.label(RichText::new(at).size(16.0).color(theme::SOFT));
            ui.add_space(16.0);
            card(ui, |ui| match live.progress {
                Some((stage, done, total)) => {
                    let share = done as f32 / total.max(1) as f32;
                    ui.horizontal(|ui| {
                        ui.label(strong(format!("{:.0}%", (share * 100.0).floor()), 40.0));
                        ui.with_layout(Layout::right_to_left(Align::Max), |ui| {
                            ui.add_space(4.0);
                            if let Some(since) = live.since
                                && share > 0.03
                                && share < 1.0
                            {
                                let left = since.elapsed().as_secs_f32() * (1.0 - share) / share;
                                ui.label(format!("About {} left in this part", time(left)));
                            }
                        });
                    });
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 12.0), Sense::hover());
                    ui.painter().rect_filled(rect, 4, theme::FREE);
                    let mut fill = rect;
                    fill.set_width(rect.width() * share);
                    ui.painter().rect_filled(fill, 4, theme::ACCENT);
                    let what = match stage {
                        Stage::Checking => "Reading every sector once, before anything is moved",
                        Stage::Copying => "Copying, and reading every part back to compare it",
                    };
                    ui.label(format!("{what}. {} of {}.", human(done), human(total)));
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if live.text.is_empty() { "Preparing..." } else { &live.text });
                    });
                }
            });
            ui.add_space(8.0);
            timeline(ui, &work.steps, live.step, waiting);
        });
    }

    fn unfinished(&mut self, ui: &mut Ui, job: &Job) {
        let undo = job.can_undo();
        let (mut resume, mut back) = (false, false);
        footer(ui, |ui| {
            resume = button(ui, true, true, "Finish the job").clicked();
            back = undo && button(ui, true, false, "Put it back").clicked();
        });
        body(ui, |ui| {
            self.message(ui);
            ui.label(strong("A job is not finished", 28.0));
            ui.label(
                RichText::new("Your files are complete, but the drive being moved stays offline until this is done.")
                    .size(16.0)
                    .color(theme::SOFT),
            );
            ui.add_space(16.0);
            if let Some(mv) = &job.moving {
                card(ui, |ui| {
                    ui.label(strong(
                        format!("{} of {} are in the new place", human(mv.done), human(mv.from.len)),
                        16.0,
                    ));
                    map::meter(ui, mv.done as f32 / mv.from.len as f32);
                });
                ui.add_space(8.0);
            }
            timeline(ui, &job.text, job.at, false);
            ui.add_space(8.0);
            notice(
                ui,
                true,
                "Until then",
                "Do not format or delete anything on this disk, and do not run repair tools on it.",
            );
            if undo {
                ui.add_space(8.0);
                soft(ui, "\"Put it back\" returns the drive to where it was. Steps that are done stay done.");
            }
        });
        if resume {
            self.work(job.text.clone(), move |runner, cancel, event| runner.resume(cancel, event));
        } else if back {
            self.work(job.text.clone(), move |runner, _, event| runner.undo(event));
        }
    }
}

fn usage(ui: &mut Ui, disk: &DiskInfo, id: Guid) {
    let len = disk.table.as_ref().and_then(|t| t.get(id)).map_or(1, |e| e.len);
    let free = disk.volumes.get(&id).map_or(0, |v| v.free);
    ui.add_space(4.0);
    map::meter(ui, 1.0 - free as f32 / len as f32);
    ui.add_space(3.0);
    soft(ui, format!("{} free of {}", human(free), human(len)));
    // As tall as the card with the slider.
    ui.add_space(12.0);
}

fn steps(ui: &mut Ui, disk: &DiskInfo, plan: &Plan) {
    ui.label(strong("What will happen", 16.0));
    timeline(ui, &disk.describe(plan), usize::MAX, false);
}

/// Numbered steps joined by a line. Steps before `at` are done; `usize::MAX` means not started.
fn timeline(ui: &mut Ui, steps: &[String], at: usize, waiting: bool) {
    let last = steps.len().saturating_sub(1);
    for (i, text) in steps.iter().enumerate() {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
        let center = Pos2::new(rect.left() + 12.0, rect.center().y);
        let painter = ui.painter();
        if i < last {
            painter.vline(center.x, center.y..=center.y + 32.0, Stroke::new(2.0, theme::LINE));
        }
        let state = if at == usize::MAX || waiting { Ordering::Greater } else { i.cmp(&at) };
        let (fill, ink): (Color32, Color32) = match state {
            Ordering::Less => (theme::USED, theme::INK),
            Ordering::Equal => (theme::ACCENT, theme::PAPER),
            Ordering::Greater => (theme::PAPER, theme::INK),
        };
        painter.circle(
            center,
            10.0,
            fill,
            Stroke::new(1.5, if state == Ordering::Greater { theme::SOFT } else { fill }),
        );
        let font = egui::FontId::new(13.0, theme::bold());
        painter.text(center, egui::Align2::CENTER_CENTER, (i + 1).to_string(), font, ink);
        let family = if state == Ordering::Equal { theme::bold() } else { egui::FontFamily::Proportional };
        let text = if state == Ordering::Less { format!("{text}  (done)") } else { text.clone() };
        let at = Pos2::new(rect.left() + 36.0, rect.center().y);
        painter.text(at, egui::Align2::LEFT_CENTER, text, egui::FontId::new(15.0, family), theme::INK);
    }
}

/// Whole GB where possible, which reads better than 23.7.
fn round(mb: u64) -> u64 {
    if mb >= 4096 { mb / 1024 * 1024 } else { mb }
}

/// Each moved byte is read, written and read back, after one pass that only reads.
fn duration(plan: &Plan) -> String {
    let moves = plan.steps.iter().filter(|s| matches!(s, Step::Move { .. }));
    let bytes: u64 = moves.filter_map(|s| Some(plan.tables.first()?.get(s.id())?.len)).sum();
    if bytes == 0 {
        return "Nothing has to be moved, so this takes about a minute.".into();
    }
    let at = |mb_per_second: u64| time((bytes / MIB * 4 / mb_per_second + 60) as f32);
    format!("Roughly {} on an SSD, {} on a hard disk.", at(800), at(100))
}

fn sentence(text: &str) -> String {
    let mut c = text.chars();
    let first = c.next().map(|f| f.to_uppercase().to_string()).unwrap_or_default();
    format!("{first}{}.", c.as_str())
}

fn time(secs: f32) -> String {
    match secs as u64 {
        0..=9 => "a few seconds".into(),
        s @ 10..=89 => format!("{s} seconds"),
        s @ 90..=5400 => format!("{} minutes", s.div_ceil(60)),
        s => format!("{:.1} hours", s as f32 / 3600.0),
    }
}
