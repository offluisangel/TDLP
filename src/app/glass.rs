//! Light glass over a fully opaque, app-owned backdrop.
use eframe::egui::{self, Color32, Frame, Stroke};

pub(super) const ACCENT: Color32 = Color32::from_rgb(0x91, 0x46, 0xff);
pub(super) const PURPLE: Color32 = Color32::from_rgb(0x65, 0x24, 0xc4);
pub(super) const TEXT: Color32 = Color32::from_rgb(33, 24, 53);
pub(super) const DIM: Color32 = Color32::from_rgb(81, 72, 103);
pub(super) const OK: Color32 = Color32::from_rgb(12, 96, 76);
pub(super) const ALERT: Color32 = Color32::from_rgb(138, 54, 15);
pub(super) const SELECTED: Color32 = Color32::from_rgb(229, 215, 255);
const EDGE: Color32 = Color32::from_rgb(125, 113, 149);
const FIELD: Color32 = Color32::from_rgb(245, 241, 255);
const SHADOW: egui::epaint::Shadow = egui::epaint::Shadow {
    offset: [0, 5],
    blur: 18,
    spread: 0,
    color: Color32::from_rgba_premultiplied(7, 4, 16, 26),
};

pub(super) fn frost(frame: Frame) -> Frame {
    frame
        .fill(Color32::from_white_alpha(116))
        .stroke(Stroke::new(1.0_f32, Color32::from_white_alpha(150)))
        .corner_radius(15)
        .shadow(SHADOW)
}

pub(super) fn style(context: &egui::Context) {
    context.set_theme(egui::ThemePreference::Light);
    let mut style = (*context.style()).clone();
    let v = &mut style.visuals;
    v.panel_fill = Color32::TRANSPARENT;
    // Keep underlying glyphs from showing through popups and dialogs.
    v.window_fill = Color32::from_white_alpha(232);
    v.window_stroke = Stroke::new(1.0_f32, Color32::from_white_alpha(170));
    v.window_corner_radius = 15.into();
    v.menu_corner_radius = 10.into();
    v.window_shadow = SHADOW;
    v.popup_shadow = SHADOW;
    v.extreme_bg_color = FIELD;
    v.text_edit_bg_color = Some(Color32::WHITE);
    v.weak_text_color = Some(DIM);
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = SELECTED;
    v.selection.stroke = Stroke::new(2.0_f32, PURPLE);
    v.hyperlink_color = PURPLE;
    v.text_cursor.stroke.color = PURPLE;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(211, 202, 229));
    v.widgets.noninteractive.fg_stroke.color = TEXT;
    for (widget, fill, stroke) in [
        (&mut v.widgets.inactive, FIELD, Stroke::new(1.0_f32, EDGE)),
        (&mut v.widgets.hovered, SELECTED, Stroke::new(1.0_f32, ACCENT)),
        (&mut v.widgets.active, SELECTED, Stroke::new(2.0_f32, PURPLE)),
        (&mut v.widgets.open, SELECTED, Stroke::new(2.0_f32, PURPLE)),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = stroke;
        widget.fg_stroke.color = TEXT;
        widget.corner_radius = 8.into();
    }
    style.spacing.item_spacing = egui::vec2(10.0, 12.0);
    style.spacing.button_padding = egui::vec2(14.0, 9.0);
    style.spacing.interact_size.y = 40.0;
    context.set_style(style);
}

pub(super) fn backdrop(context: &egui::Context) -> egui::TextureHandle {
    // Sample diffuse pools of light once. Linear filtering scales this small
    // texture to any viewport without a blur pass or desktop transparency.
    let mut image = egui::ColorImage::filled([192, 128], Color32::WHITE);
    for y in 0..128 {
        for x in 0..192 {
            let u = x as f32 / 191.0;
            let v = y as f32 / 127.0;
            let glow = |x: f32, y: f32, w: f32, h: f32| {
                (-((u - x) / w).powi(2) - ((v - y) / h).powi(2)).exp()
            };
            let violet = glow(0.12, 0.24, 0.24, 0.34) + glow(0.86, 0.79, 0.29, 0.33);
            let lilac = glow(0.84, 0.06, 0.23, 0.25) + glow(0.31, 1.0, 0.32, 0.25);
            image[(x, y)] = Color32::from_rgb(
                (246.0 - 36.0 * violet - 14.0 * lilac) as u8,
                (245.0 - 49.0 * violet - 31.0 * lilac) as u8,
                251,
            );
        }
    }
    context.load_texture("lavender", image, egui::TextureOptions::LINEAR)
}
