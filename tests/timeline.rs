use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};

#[path = "../src/app/timeline.rs"]
mod timeline;

struct View {
    ctx: egui::Context,
    range: (u32, u32),
}

impl View {
    fn new(range: (u32, u32)) -> Self {
        let mut view = Self { ctx: Default::default(), range };
        assert!(!view.frame(vec![]));
        view
    }

    fn frame(&mut self, events: Vec<Event>) -> bool {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(220.0, 60.0))),
            events,
            ..Default::default()
        };
        let mut changed = false;
        let _ = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                let row = ui.scope(|ui| {
                    timeline::timeline(ui, 100, &mut self.range.0, &mut self.range.1)
                });
                changed |= row.inner;
                assert!(row.response.rect.height() <= 36.0);
            });
        });
        changed
    }

    fn button(&mut self, x: f32, pressed: bool) -> bool {
        let pos = pos2(x, 18.0);
        self.frame(vec![Event::PointerMoved(pos), Event::PointerButton {
            pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
        }])
    }

    fn drag(&mut self, from: f32, to: f32) {
        self.button(from, true);
        assert!(self.frame(vec![Event::PointerMoved(pos2(to, 18.0))]));
        assert!(!self.button(to, false));
    }
}

#[test]
fn start_stops_before_end_and_can_be_pulled_back_to_zero() {
    let mut view = View::new((20, 80));
    view.drag(50.0, 230.0);
    assert_eq!(view.range, (79, 80));
    view.drag(168.0, -10.0);
    assert_eq!(view.range, (0, 80));
}

#[test]
fn end_stops_after_start_and_can_be_pulled_back_to_duration() {
    let mut view = View::new((20, 80));
    view.drag(170.0, -10.0);
    assert_eq!(view.range, (20, 21));
    view.drag(52.0, 230.0);
    assert_eq!(view.range, (20, 100));
}

#[test]
fn rail_click_selects_nearer_handle_for_arrow_keys() {
    let mut view = View::new((0, 100));
    for (x, key, clicked, adjusted) in [
        (60.0, Key::ArrowRight, (25, 100), (26, 100)),
        (160.0, Key::ArrowLeft, (26, 75), (26, 74)),
    ] {
        let pressed = view.button(x, true);
        assert!(view.button(x, false) || pressed);
        assert_eq!(view.range, clicked);
        assert!(view.frame(vec![Event::Key {
            key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE,
        }]));
        assert_eq!(view.range, adjusted);
    }
}
