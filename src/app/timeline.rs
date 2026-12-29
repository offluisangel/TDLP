use eframe::egui::{self, Color32, Key, Modifiers, Rect, Sense, Stroke, pos2, vec2};

const ACCENT: Color32 = Color32::from_rgb(0x91, 0x46, 0xff);
const PURPLE: Color32 = Color32::from_rgb(0x65, 0x24, 0xc4);
const TRACK: Color32 = Color32::from_rgb(229, 215, 255);

/// Edit a nonempty interval in whole seconds. Zero duration has no selectable range.
pub fn timeline(ui: &mut egui::Ui, duration: u32, start: &mut u32, end: &mut u32) -> bool {
    let before = (*start, *end);
    let (id, rect) = ui.allocate_space(vec2(ui.available_width().max(21.0), 36.0));
    let rail = rect.shrink2(vec2(10.0, 0.0));
    let y = rail.center().y;
    let painter = ui.painter_at(rect);
    painter.line_segment(
        [rail.left_center(), rail.right_center()],
        Stroke::new(6.0_f32, TRACK),
    );
    if duration == 0 {
        (*start, *end) = (0, 0);
        return before != (*start, *end);
    }
    *start = (*start).min(duration - 1);
    *end = (*end).clamp(*start + 1, duration);
    let x = |second: u32| rail.left() + rail.width() * (second as f32 / duration as f32);

    // Split the whole rail, not just the knobs. Even subpixel selections have
    // two distinct targets, and egui retains the pressed id across the split.
    let middle = (x(*start) + x(*end)) * 0.5;
    let left = Rect::from_min_max(rect.min, pos2(middle, rect.bottom()));
    let right = Rect::from_min_max(pos2(middle, rect.top()), rect.max);
    let mut active = [false; 2];
    for (i, area) in [left, right].into_iter().enumerate() {
        let response = ui.interact(area, id.with(i), Sense::click_and_drag());
        let (value, min, max, label) = if i == 0 {
            (&mut *start, 0, *end - 1, "Start")
        } else {
            (&mut *end, *start + 1, duration, "End")
        };
        if let Some(pointer) = response.interact_pointer_pos() {
            response.request_focus();
            let fraction = (pointer.x - rail.left()) / rail.width();
            *value = ((fraction * duration as f32).round() as u32).clamp(min, max);
        }
        if response.has_focus() {
            ui.memory_mut(|m| m.set_focus_lock_filter(response.id, egui::EventFilter {
                horizontal_arrows: true,
                ..Default::default()
            }));
            ui.input_mut(|input| {
                if input.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                    *value = value.saturating_sub(1).max(min);
                }
                if input.consume_key(Modifiers::NONE, Key::ArrowRight) {
                    *value = value.saturating_add(1).min(max);
                }
            });
        }
        active[i] = response.hovered() || response.has_focus() || response.dragged();
        response.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), *value as f64, label));
        response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    }

    let a = x(*start);
    let b = x(*end);
    painter.line_segment([pos2(a, y), pos2(b, y)], Stroke::new(6.0_f32, ACCENT));
    // Stagger the grips vertically when they would otherwise hide each other.
    let offset = (16.0_f32.powi(2) - (b - a).powi(2)).max(0.0).sqrt() * 0.5;
    for (center, highlighted) in [
        (pos2(a, y - offset), active[0]),
        (pos2(b, y + offset), active[1]),
    ] {
        let color = if highlighted { PURPLE } else { ACCENT };
        painter.circle(center, 7.0, Color32::WHITE, Stroke::new(2.0_f32, color));
        if highlighted {
            painter.circle_filled(center, 4.0, color);
        }
    }
    before != (*start, *end)
}
