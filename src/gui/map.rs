//! The disk map: every partition as a block, filled up to its used space.

use super::theme;
use eframe::egui::{self, Align2, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, vec2};
use partslide::layout::{Guid, Table, human};
use partslide::plan::DiskInfo;

enum Block {
    Part(Guid),
    Gap,
}

/// Draws `table` across the whole width. `marked` partitions get a frame in the accent colour.
/// Returns the partition that was clicked.
pub fn show(ui: &mut Ui, disk: &DiskInfo, table: &Table, marked: &[Guid], height: f32) -> Option<Guid> {
    let mut blocks: Vec<(u64, u64, Block)> =
        table.entries.iter().map(|e| (e.start, e.len, Block::Part(e.id))).collect();
    blocks.extend(table.gaps().into_iter().map(|(start, len)| (start, len, Block::Gap)));
    blocks.sort_by_key(|b| b.0);
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let widths = widths(&blocks.iter().map(|b| b.1).collect::<Vec<_>>(), area.width());
    let mut x = area.left();
    let mut clicked = None;
    for ((start, len, block), width) in blocks.iter().zip(widths) {
        let rect = Rect::from_min_size(Pos2::new(x, area.top()), Vec2::new(width - 3.0, height));
        x += width;
        let painter = ui.painter_at(rect.expand(2.0));
        let (title, detail) = match block {
            Block::Gap => {
                painter.rect(rect, 3, theme::PAPER, Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
                ("Unallocated".to_owned(), human(*len))
            }
            Block::Part(id) => {
                let volume = disk.volumes.get(id);
                let free = volume.map_or(0, |v| v.free);
                // Free space of the *current* partition minus what the plan takes or gives.
                let old = disk.table.as_ref().and_then(|t| t.get(*id)).map_or(*len, |e| e.len);
                let used = if free > 0 { old.saturating_sub(free) } else { *len };
                let share = (used as f32 / *len as f32).clamp(0.0, 1.0);
                painter.rect_filled(rect, 3, theme::TINT);
                let mut fill = rect;
                fill.set_width(rect.width() * share);
                painter.rect_filled(fill, 3, if free > 0 { theme::BLOCK } else { theme::LINE });
                if marked.contains(id) {
                    painter.rect_stroke(rect, 3, Stroke::new(2.5, theme::ACCENT), StrokeKind::Inside);
                }
                let response = ui.interact(rect, ui.scope_id().with((*start, *id, "block")), Sense::click());
                if response.on_hover_text(format!("{}, {}", disk.name_of(*id), human(*len))).clicked() {
                    clicked = Some(*id);
                }
                let left = (*len).saturating_sub(used);
                let detail = if free > 0 { format!("{}, {} free", human(*len), human(left)) } else { human(*len) };
                (disk.name_of(*id), detail)
            }
        };
        if rect.width() > 60.0 {
            let at = rect.left_top() + vec2(10.0, 9.0);
            let painter = painter.with_clip_rect(rect.shrink(4.0));
            painter.text(at, Align2::LEFT_TOP, title, FontId::new(15.0, theme::bold()), theme::INK);
            painter.text(at + vec2(0.0, 21.0), Align2::LEFT_TOP, detail, FontId::proportional(13.0), theme::INK);
        }
    }
    clicked
}

/// Shares the width by size, but keeps small partitions visible.
fn widths(sizes: &[u64], total: f32) -> Vec<f32> {
    const MIN: f32 = 14.0;
    let sum: f32 = sizes.iter().map(|s| *s as f32).sum::<f32>().max(1.0);
    let raw: Vec<f32> = sizes.iter().map(|s| (*s as f32 / sum * total).max(MIN)).collect();
    let over = raw.iter().sum::<f32>() - total;
    let wide: f32 = raw.iter().filter(|w| **w > 4.0 * MIN).sum::<f32>().max(1.0);
    raw.iter().map(|w| if *w > 4.0 * MIN { w - over * w / wide } else { *w }).collect()
}

pub fn legend(ui: &mut Ui) {
    ui.horizontal(|ui| {
        for (color, text) in [(theme::BLOCK, "used"), (theme::TINT, "free"), (theme::PAPER, "unallocated")] {
            let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), Sense::hover());
            ui.painter().rect(r, 2, color, Stroke::new(1.0, theme::LINE), StrokeKind::Inside);
            ui.label(egui::RichText::new(text).size(12.5).color(theme::SOFT));
            ui.add_space(8.0);
        }
    });
}
