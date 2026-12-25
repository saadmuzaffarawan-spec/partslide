//! The disk map: every partition as a block in its real order, filled up to its used space.

use super::theme::{self, strong};
use eframe::egui::{
    self, Align2, FontId, Rect, Sense, Stroke, StrokeKind, TextFormat, Ui, pos2, text::LayoutJob, vec2,
};
use partslide::layout::{Guid, Table, human};
use partslide::plan::{DiskInfo, Source};

/// What the map marks: the drive that receives, the one that gives, and how much.
#[derive(Clone, Copy, Default)]
pub struct Marks {
    pub to: Option<Guid>,
    pub from: Option<Source>,
    /// Space already added, so on the "after" map only.
    pub gained: u64,
}

pub struct Answer {
    pub clicked: Option<Guid>,
    /// Bytes per point, to turn a drag into an amount.
    pub scale: f64,
    pub drag: f32,
}

const HEIGHT: f32 = 64.0;

pub fn show(ui: &mut Ui, disk: &DiskInfo, table: &Table, marks: Marks) -> Answer {
    let mut blocks: Vec<(u64, u64, Option<Guid>)> =
        table.entries.iter().map(|e| (e.start, e.len, Some(e.id))).collect();
    blocks.extend(table.gaps().into_iter().map(|(start, len)| (start, len, None)));
    blocks.sort_by_key(|b| b.0);
    let (area, whole) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::drag());
    let sizes: Vec<u64> = blocks.iter().map(|b| b.1).collect();
    let (widths, scale) = widths(&sizes, area.width());
    let mut answer = Answer { clicked: None, scale, drag: whole.drag_delta().x };
    let mut x = area.left();
    for ((start, len, id), width) in blocks.iter().zip(widths) {
        let rect = Rect::from_min_size(pos2(x, area.top()), vec2(width - 4.0, HEIGHT));
        x += width;
        let painter = ui.painter_at(rect.expand(3.0));
        let Some(id) = id else {
            let chosen = marks.from == Some(Source::Gap(*start));
            painter.rect_filled(rect, 4, theme::PAPER);
            let line = if chosen { Stroke::new(2.0, theme::ACCENT) } else { Stroke::new(1.0, theme::LINE) };
            painter.rect_stroke(rect, 4, line, StrokeKind::Inside);
            label(ui, rect, "Unallocated", &human(*len), theme::SOFT);
            continue;
        };
        let volume = disk.volumes.get(id);
        let free = volume.map_or(0, |v| v.free);
        let old = disk.table.as_ref().and_then(|t| t.get(*id)).map_or(*len, |e| e.len);
        let name = disk.name_of(*id);
        if free == 0 || table.get(*id).is_some_and(|e| e.kind != partslide::layout::TYPE_BASIC) {
            painter.rect_filled(rect, 4, theme::FIXED);
            label(ui, rect, &name, &human(*len), theme::SOFT);
        } else {
            let used = old.saturating_sub(free);
            let left = len.saturating_sub(used);
            let part = |bytes: u64| rect.width() * (bytes as f64 / *len as f64).clamp(0.0, 1.0) as f32;
            painter.rect_filled(rect, 4, theme::FREE);
            let mut fill = rect;
            fill.set_width(part(used));
            painter.rect_filled(fill, 4, if left < len / 10 { theme::FULL } else { theme::USED });
            if marks.gained > 0 && marks.to == Some(*id) {
                let mut new = rect;
                new.set_left(rect.right() - part(marks.gained));
                painter.rect_filled(new, 4, theme::ACCENT);
                if new.width() > 64.0 {
                    let text = format!("+{}", human(marks.gained));
                    painter.text(
                        new.center(),
                        Align2::CENTER_CENTER,
                        text,
                        FontId::new(16.0, theme::bold()),
                        theme::PAPER,
                    );
                }
            }
            if marks.to == Some(*id) || marks.from == Some(Source::Partition(*id)) {
                painter.rect_stroke(rect, 4, Stroke::new(2.0, theme::ACCENT), StrokeKind::Inside);
            }
            let mut room = rect;
            if marks.gained > 0 && marks.to == Some(*id) {
                room.set_right(rect.right() - part(marks.gained));
            }
            label(ui, room, &name, &format!("{} free of {}", human(left), human(*len)), theme::INK);
        }
        let response = ui.interact(rect, whole.id.with(*id), Sense::click());
        let entry = table.get(*id);
        let hint = match entry.and_then(|e| disk.why_not_resize(e)) {
            Some(why) => format!("{name}, {}\nNot available: {why}", human(*len)),
            None => format!("{name}, {}", human(*len)),
        };
        if response.on_hover_text(hint).clicked() {
            answer.clicked = Some(*id);
        }
    }
    answer
}

/// Two lines inside a block, cut with an ellipsis, or nothing if there is no room.
fn label(ui: &Ui, rect: Rect, title: &str, detail: &str, color: egui::Color32) {
    if rect.width() < 56.0 {
        return;
    }
    let mut y = rect.top() + 10.0;
    for (text, font) in [(title, FontId::new(15.0, theme::bold())), (detail, FontId::proportional(13.0))] {
        let mut job = LayoutJob::single_section(text.into(), TextFormat::simple(font, color));
        job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 24.0);
        let galley = ui.painter().layout_job(job);
        let height = galley.size().y;
        ui.painter().galley(pos2(rect.left() + 12.0, y), galley, color);
        y += height + 2.0;
    }
}

/// Shares the width by size but keeps small partitions visible. Also returns bytes per point.
fn widths(sizes: &[u64], total: f32) -> (Vec<f32>, f64) {
    const MIN: f32 = 16.0;
    let sum = sizes.iter().sum::<u64>().max(1) as f64;
    let small = |s: &u64| (*s as f64 / sum * f64::from(total)) < f64::from(MIN);
    let fixed = sizes.iter().filter(|s| small(s)).count() as f32 * MIN;
    let rest = sizes.iter().filter(|s| !small(s)).sum::<u64>().max(1) as f64;
    let scale = rest / f64::from((total - fixed).max(1.0));
    (sizes.iter().map(|s| if small(s) { MIN } else { (*s as f64 / scale) as f32 }).collect(), scale)
}

/// A thin bar showing how full a drive is.
pub fn meter(ui: &mut Ui, used: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
    ui.painter().rect_filled(rect, 4, theme::FREE);
    let mut fill = rect;
    fill.set_width(rect.width() * used.clamp(0.0, 1.0));
    ui.painter().rect_filled(fill, 4, if used > 0.9 { theme::FULL } else { theme::USED });
}

pub fn legend(ui: &mut Ui) {
    let items = [
        (theme::USED, "Used"),
        (theme::FREE, "Free"),
        (theme::ACCENT, "Added"),
        (theme::FIXED, "System, stays as it is"),
    ];
    ui.horizontal(|ui| {
        for (color, text) in items {
            let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
            ui.painter().rect_filled(r, 2, color);
            theme::soft(ui, text);
            ui.add_space(8.0);
        }
    });
}

pub fn caption(ui: &mut Ui, text: &str) {
    ui.label(strong(text, 14.0).color(theme::SOFT));
}
