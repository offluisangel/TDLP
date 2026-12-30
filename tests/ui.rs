//! Window-state tests: what the desktop app decides, without opening a window.
//!
//! The background worker is replaced by a recording transport so every decision
//! can be inspected synchronously; one test also drives the real worker thread
//! with a fake engine executable.

#![allow(dead_code)]

use std::{
    collections::VecDeque,
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

#[path = "../src/app/mod.rs"]
mod app;

use app::controller::{App, CloseState, EngineStatus, Extent, LiveQualities, LookupState, Transport};
use app::service::{Command, Event, JobView, Recovery, Service};
use app::settings::{EngineSettings, engine_settings_from};
use app::view::Window;
use eframe::egui::{self, epaint::Shape};
use twitch_dlp_ui::{
    Engine, JobId, JobState, Link, LinkKind, Problem, ProblemKind, Progress, Queue, Request,
};

const VOD: &str = "https://www.twitch.tv/videos/12345";
const TRACKER: &str = "https://twitchtracker.com/example/streams/67890";
const CLIP: &str = "https://clips.twitch.tv/ExampleClip";

fn problem(kind: ProblemKind, detail: &str) -> Problem {
    Problem {
        kind,
        detail: detail.to_owned(),
    }
}

fn listing_failed() -> Problem {
    problem(ProblemKind::Listing, "No pudimos listar las calidades.")
}

fn formats() -> Vec<twitch_dlp_ui::Format> {
    vec![
        twitch_dlp_ui::Format {
            id: "1080p60".to_owned(),
            resolution: Some("1920x1080".to_owned()),
            fps: Some("60".to_owned()),
        },
        twitch_dlp_ui::Format {
            id: "480p30".to_owned(),
            resolution: Some("852x480".to_owned()),
            fps: Some("30".to_owned()),
        },
    ]
}

/// Records what the window asks for and replays the answers the worker would
/// send, so a test drives the controller without any thread or window.
#[derive(Default)]
struct Fake {
    commands: Vec<Command>,
    events: VecDeque<Event>,
}

impl Fake {
    fn push(&mut self, event: Event) {
        self.events.push_back(event);
    }

    fn enqueued(&self) -> Vec<&twitch_dlp_ui::Request> {
        self.commands
            .iter()
            .filter_map(|command| match command {
                Command::Enqueue { request } | Command::ResumeRequest { request, .. } => Some(request),
                _ => None,
            })
            .collect()
    }

    fn shutdowns(&self) -> usize {
        self.commands
            .iter()
            .filter(|command| matches!(command, Command::Shutdown))
            .count()
    }

    fn lookups(&self) -> Vec<(u64, Link)> {
        self.commands
            .iter()
            .filter_map(|command| match command {
                Command::Lookup {
                    generation, link, ..
                } => Some((*generation, link.clone())),
                _ => None,
            })
            .collect()
    }

    fn live_quality_lookups(&self) -> Vec<(u64, &Link)> {
        self.commands.iter().filter_map(|command| match command {
            Command::LookupLiveQualities { generation, link, .. } => Some((*generation, link)),
            _ => None,
        }).collect()
    }

    fn verifications(&self) -> usize {
        self.commands
            .iter()
            .filter(|command| matches!(command, Command::Verify { .. }))
            .count()
    }
}

impl Transport for Fake {
    fn send(&mut self, command: Command) {
        self.commands.push(command);
    }

    fn drain(&mut self) -> Vec<Event> {
        self.events.drain(..).collect()
    }
}

struct Harness {
    app: App<Fake>,
    root: PathBuf,
}

impl Harness {
    fn new() -> Self {
        static ID: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "tdu-ui-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("out")).unwrap();
        let mut app = App::new(
            Fake::default(),
            EngineSettings::new(root.join("engine").display().to_string()),
        );
        app.set_destination(&root.join("out").display().to_string());
        Self { app, root }
    }

    fn fake(&self) -> &Fake {
        self.app.transport()
    }

    fn ready(&mut self) {
        self.fake_mut().push(Event::Verified {
            version: Ok("0.6.8".to_owned()),
            vod: Ok(()),
            recovery: None,
        });
        self.app.poll();
        assert!(matches!(self.app.engine, EngineStatus::Ready { .. }));
    }

    fn ready_without_ffmpeg(&mut self) {
        self.fake_mut().push(Event::Verified {
            version: Ok("0.6.8".to_owned()),
            vod: Err(problem(ProblemKind::Engine, "FFmpeg is required")),
            recovery: None,
        });
        self.app.poll();
    }

    fn fake_mut(&mut self) -> &mut Fake {
        self.app.transport_mut()
    }

    fn lookup(&mut self, address: &str) -> u64 {
        self.app.edit_link(address);
        self.app.lookup();
        self.fake()
            .lookups()
            .last()
            .map(|(generation, _)| *generation)
            .unwrap()
    }

    fn formats(&mut self, address: &str) -> u64 {
        let generation = self.lookup(address);
        self.fake_mut().push(Event::Formats {
            generation,
            result: Ok(formats()),
        });
        self.app.poll();
        assert!(matches!(self.app.lookup, LookupState::Ready));
        generation
    }

    fn enqueue_vod(&mut self) {
        self.formats(VOD);
        assert!(self.app.enqueue());
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct NativeForm {
    context: egui::Context,
    window: Window<Fake>,
    size: egui::Vec2,
    images: usize,
    paste_requests: usize,
    shapes: Vec<Shape>,
}

impl NativeForm {
    fn new() -> Self {
        let mut app = App::new(
            Fake::default(),
            EngineSettings::new("/nonexistent/twitch-dlp"),
        );
        app.transport_mut().push(Event::Verified {
            version: Ok("0.6.8".to_owned()),
            vod: Ok(()),
            recovery: None,
        });
        let context = egui::Context::default();
        let window = Window::headless(&context, app);
        Self {
            context,
            window,
            size: egui::vec2(1280.0, 820.0),
            images: 0,
            paste_requests: 0,
            shapes: Vec::new(),
        }
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> Vec<(String, egui::Pos2)> {
        self.frame_at(0.75, events)
    }

    fn frame_at(&mut self, time: f64, events: Vec<egui::Event>) -> Vec<(String, egui::Pos2)> {
        fn collect(shape: &Shape, painted: &mut Vec<Shape>) {
            if let Shape::Vec(shapes) = shape {
                for shape in shapes {
                    collect(shape, painted);
                }
            } else {
                painted.push(shape.clone());
            }
        }

        let output = self.context.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
                // Sample the spinner away from the degenerate zero-length arc at time zero.
                time: Some(time),
                events,
                ..Default::default()
            },
            |ctx| self.window.frame(ctx),
        );
        self.paste_requests += output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .filter(|cmd| matches!(cmd, egui::ViewportCommand::RequestPaste))
            .count();
        self.shapes.clear();
        for shape in &output.shapes {
            collect(&shape.shape, &mut self.shapes);
        }
        let labels = self
            .shapes
            .iter()
            .filter_map(|shape| match shape {
                Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    text.galley.rect.center() + text.pos.to_vec2(),
                )),
                _ => None,
            })
            .collect();
        self.images = self
            .context
            .tessellate(output.shapes, output.pixels_per_point)
            .into_iter()
            .filter(|shape| matches!(
                &shape.primitive,
                egui::epaint::Primitive::Mesh(mesh)
                    if mesh.texture_id != egui::TextureId::default()
            ))
            .count();
        labels
    }

    fn text_bounds(&self, label: &str) -> egui::Rect {
        self.shapes
            .iter()
            .find_map(|shape| match shape {
                Shape::Text(text) if text.galley.text() == label => {
                    Some(text.galley.rect.translate(text.pos.to_vec2()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing painted text: {label}"))
    }

    fn painted_rects(&self) -> impl Iterator<Item = (egui::Rect, egui::Color32)> + '_ {
        self.shapes.iter().filter_map(|shape| match shape {
            Shape::Rect(rect) => Some((rect.rect, rect.fill)),
            _ => None,
        })
    }

    fn surface_at(&self, point: egui::Pos2) -> egui::Rect {
        self.painted_rects()
            .filter(|(rect, fill)| rect.contains(point) && *fill != egui::Color32::TRANSPARENT)
            .map(|(rect, _)| rect)
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .expect("missing painted surface")
    }

    fn set_running(&mut self, id: JobId, progress: Progress) {
        self.window.controller().transport_mut().push(Event::Jobs {
            jobs: vec![row(id, LinkKind::Vod, JobState::Running, progress)],
            active: Some(id),
        });
    }

    fn labels(&mut self) -> Vec<String> {
        self.frame(vec![])
            .into_iter()
            .map(|(text, _)| text)
            .collect()
    }

    fn click(&mut self, label: &str) {
        self.click_with(label, egui::PointerButton::Primary);
    }

    fn click_with(&mut self, label: &str, button: egui::PointerButton) {
        let pos = self
            .frame(vec![])
            .into_iter()
            .find_map(|(text, pos)| (text == label).then_some(pos))
            .unwrap_or_else(|| panic!("missing control: {label}"));
        for pressed in [true, false] {
            self.frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
    }

    fn replace_text(&mut self, label: &str, value: &str) {
        self.click(label);
        self.frame(vec![
            egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            egui::Event::Paste(value.into()),
        ]);
    }

    fn begin_lookup(&mut self, address: &str) -> u64 {
        self.window.controller().edit_link(address);
        self.click("Look Up");
        self.window
            .controller()
            .transport()
            .lookups()
            .last()
            .unwrap()
            .0
    }

    fn answer(&mut self, generation: u64, result: Result<Vec<twitch_dlp_ui::Format>, Problem>) {
        self.window
            .controller()
            .transport_mut()
            .push(Event::Formats { generation, result });
    }
}

#[test]
fn native_glass_has_a_translucent_viewport_and_light_frosted_surfaces() {
    let mut form = NativeForm::new();
    form.frame(vec![]);
    let visuals = &form.context.style().visuals;
    assert!(!visuals.dark_mode);
    assert!(form.painted_rects().any(|(rect, fill)| {
        rect == egui::Rect::from_min_size(egui::Pos2::ZERO, form.size)
            && fill == egui::Color32::from_white_alpha(199)
    }));
    assert_eq!(form.images, 1, "only the navigation logo");
    let frosted = |fill: egui::Color32| {
        let [r, g, b, a] = fill.to_srgba_unmultiplied();
        r.min(g).min(b) >= 245 && (100..255).contains(&a)
    };
    assert!(frosted(visuals.window_fill));
    assert!((220..=235).contains(&visuals.window_fill.a()));
    for label in ["New Download", "Download Details"] {
        let center = form.text_bounds(label).center();
        assert!(form.painted_rects().any(|(rect, fill)| {
            rect.contains(center) && rect.height() > 80.0 && frosted(fill) && fill.a() <= 130
        }), "{label}");
    }
}

#[test]
fn native_download_routes_queue_and_settings_away_from_the_draft() {
    let mut form = NativeForm::new();
    form.size.x = 760.0;
    let labels = form.labels();
    assert!(labels.iter().any(|text| text == "Twitch link"));
    assert!(
        !labels
            .iter()
            .any(|text| text.contains("Nothing in the queue"))
    );
    form.click("Queue");
    let labels = form.labels();
    assert!(!labels.iter().any(|text| text == "Twitch link"));
    assert!(
        labels
            .iter()
            .any(|text| text.contains("Nothing in the queue"))
    );
    form.click("Settings");
    assert!(form.labels().iter().any(|text| text == "Executable path"));
    form.click("Done");
    assert!(
        form.labels()
            .iter()
            .any(|text| text.contains("Nothing in the queue"))
    );

    let harness = Harness::new();
    let (id, _) = identifiers(&harness.root.join("out"));
    form.window.controller().transport_mut().push(Event::Jobs {
        jobs: vec![row(
            id,
            LinkKind::Vod,
            JobState::Queued,
            Progress::Indeterminate,
        )],
        active: None,
    });
    form.click("Remove");
    assert!(
        form.window
            .controller()
            .transport()
            .commands
            .iter()
            .any(|command| { matches!(command, Command::Cancel(job) if *job == id) })
    );
    assert!(!form.labels().iter().any(|text| text == "Remove"));
    form.click("New Download");
    assert!(form.labels().iter().any(|text| text == "Twitch link"));
    assert!(!form.labels().iter().any(|text| text == "Remove"));
}

#[test]
fn native_rail_navigation_centers_labels_clear_of_the_icons() {
    let mut form = NativeForm::new();
    for label in ["New Download", "Queue", "Settings"] {
        form.labels();
        let text = form.text_bounds(label);
        let button = form.surface_at(text.center());
        assert!(
            (text.center().x - button.center().x).abs() <= 2.0,
            "{label} should be centered in {button:?}, got {text:?}"
        );
        assert!(
            text.left() > button.left() + 30.0,
            "{label} overlaps the icon area in {button:?}: {text:?}"
        );
    }
}

#[test]
fn native_minutes_presets_and_custom_duration_use_the_optional_start() {
    let mut form = NativeForm::new();
    form.size = egui::vec2(960.0, 760.0);
    let harness = Harness::new();
    let (active, _) = identifiers(&harness.root.join("out"));
    form.set_running(active, Progress::Indeterminate);
    let generation = form.begin_lookup(VOD);
    form.answer(generation, Ok(formats()));
    form.click("Minutes");
    let painted = form.frame(vec![]);
    assert!(painted.iter().any(|(s, _)| s.contains("Approximate cuts")));
    assert!(painted.iter().any(|(s, _)| s == "Cancel download"), "{painted:?}");
    for label in ["Download", "Cancel download"] {
        assert!(form.text_bounds(label).bottom() <= form.size.y - 32.0);
    }
    for minutes in [5, 15, 30] {
        form.click(&format!("{minutes} min"));
        form.click("Download");
        let requests = form.window.controller().transport().enqueued();
        let section = requests.last().unwrap().section().unwrap();
        assert_eq!(section.start_seconds(), 0);
        assert_eq!(section.end_seconds(), minutes * 60);
    }
    form.click("00:00:00");
    form.frame(vec![egui::Event::Text("1:59:30".into())]);
    form.replace_text("30", "2");
    form.click("Download");
    let requests = form.window.controller().transport().enqueued();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[3].rate_limit(), None);
    assert_eq!(
        requests[3].section().unwrap().engine_arg(),
        "*01:59:30-02:01:30"
    );
}

#[test]
fn native_live_channel_accepts_a_start_to_end_and_clips_hide_ranges() {
    let mut form = NativeForm::new();
    let generation = form.begin_lookup("https://twitch.tv/example");
    form.answer(generation, Ok(formats()));
    assert!(form.labels().contains(&"Live VOD".to_owned()));
    assert_eq!(form.images, 1);
    form.click("Minutes");
    assert!(form.labels().join(" ").contains("This won’t record future footage"));
    form.click("To end");
    form.click("00:00:00");
    form.frame(vec![egui::Event::Text("15:00".into())]);
    form.click("Download");
    let requests = form.window.controller().transport().enqueued();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].link().as_str(), "https://twitch.tv/example");
    assert!(requests[0].link().is_live());
    assert_eq!(requests[0].section().unwrap().engine_arg(), "*00:15:00-inf");
    let generation = form.begin_lookup(CLIP);
    form.answer(generation, Ok(formats()));
    let labels = form.labels();
    assert!(!labels.iter().any(|s| s == "Minutes" || s == "To end"));
    form.click("Download");
    assert!(form.window.controller().transport().enqueued()[1].section().is_none());
}

#[test]
fn native_record_now_works_without_an_archive_and_hides_vod_options() {
    for failure in [listing_failed(), problem(ProblemKind::Unavailable, "No archive")] {
        let mut form = NativeForm::new();
        let generation = form.begin_lookup("https://twitch.tv/example");
        form.answer(generation, Err(failure));
        assert!(form.labels().iter().any(|s| s == "From start"));
        form.click("Record now");
        let labels = form.labels();
        assert!(labels.iter().any(|s| s == "Quality"), "{labels:?}");
        assert!(labels.iter().any(|s| s == "Best"), "{labels:?}");
        for hidden in ["Rate limit (KiB/s)", "Advanced options", "Trim", "Best available"] {
            assert!(!labels.iter().any(|s| s == hidden), "{hidden}: {labels:?}");
        }
        assert!(labels.iter().any(|s| s.contains("Streamlink")));
        assert!(labels.iter().any(|s| s.contains("queue")));
        let app = form.window.controller();
        assert!(matches!(app.live_qualities(), LiveQualities::Loading));
        if matches!(app.lookup, LookupState::Unavailable(_)) {
            let live = app.transport().live_quality_lookups()[0].0;
            app.transport_mut().push(Event::LiveQualities {
                generation: live,
                result: Err(listing_failed()),
            });
            assert!(form.labels().iter().any(|s| s.contains("You can still queue Best.")));
        }
        form.replace_text("30", "12");
        form.click("Download");
        let requests = form.window.controller().transport().enqueued();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].live_from_now(), Some(12));
        assert_eq!(requests[0].format(), None);
        form.click("From start");
        assert!(!form.labels().iter().any(|s| s == "Duration (min)"));
    }
}

#[test]
fn native_record_now_lists_exact_quality_names_without_reusing_archive_options() {
    let mut form = NativeForm::new();
    let archive = form.begin_lookup("https://twitch.tv/example");
    form.answer(archive, Ok(formats()));
    form.click("Record now");
    let app = form.window.controller();
    let lookups = app.transport().live_quality_lookups();
    assert_eq!(lookups.len(), 1);
    assert_eq!(lookups[0].1.as_str(), "https://twitch.tv/example");
    let generation = lookups[0].0;
    app.transport_mut().push(Event::LiveQualities {
        generation,
        result: Ok(vec!["480p".into(), "720p60".into(), "720p60_portrait".into()]),
    });
    let labels = form.labels();
    assert!(labels.iter().any(|s| s == "Best"));
    let duration = form.text_bounds("Duration (min)");
    let quality = form.text_bounds("Quality");
    assert_eq!(duration.top(), quality.top());
    assert!(quality.left() > duration.right());
    form.click("Best");
    let labels = form.labels();
    for name in ["480p", "720p60", "720p60_portrait"] {
        assert!(labels.iter().any(|s| s == name), "{labels:?}");
    }
    assert!(!labels.iter().any(|s| s == "1080p60"));
    form.click("720p60_portrait");
    assert_eq!(form.window.controller().live_quality(), Some("720p60_portrait"));
    form.click("Download");
    form.click("From start");
    form.click("Download");
    let requests = form.window.controller().transport().enqueued();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].live_from_now(), Some(30));
    assert_eq!(requests[0].format(), Some("720p60_portrait"));
    assert_eq!(requests[1].live_from_now(), None);
    assert_eq!(requests[1].format(), Some("1080p60"));
}

#[test]
fn live_quality_replies_are_discarded_after_mode_and_link_changes() {
    let mut harness = Harness::new();
    harness.ready();
    let archive = harness.lookup("https://twitch.tv/one");
    assert!(harness.fake().live_quality_lookups().is_empty());
    harness.app.set_live_now(true);
    let old_mode = harness.fake().live_quality_lookups()[0].0;
    harness.app.set_live_now(false);
    harness.fake_mut().push(Event::LiveQualities {
        generation: old_mode,
        result: Ok(vec!["160p".into()]),
    });
    harness.fake_mut().push(Event::Formats { generation: archive, result: Ok(formats()) });
    harness.app.poll();
    assert_eq!(harness.app.live_qualities(), &LiveQualities::Idle);
    assert_eq!(harness.app.selected_format(), Some("1080p60"));

    harness.app.set_live_now(true);
    let old_link = harness.fake().live_quality_lookups()[1].0;
    harness.lookup("https://twitch.tv/two");
    harness.app.set_live_now(true);
    let current = harness.fake().live_quality_lookups()[2].0;
    assert_ne!(old_mode, old_link);
    assert_ne!(old_link, current);
    for generation in [old_mode, old_link] {
        harness.fake_mut().push(Event::LiveQualities {
            generation,
            result: Ok(vec!["160p".into()]),
        });
    }
    harness.app.poll();
    assert_eq!(harness.app.live_qualities(), &LiveQualities::Loading);
    harness.app.select_live_quality(Some("160p"));
    assert_eq!(harness.app.live_quality(), None);
    harness.fake_mut().push(Event::LiveQualities {
        generation: current,
        result: Ok(vec!["480p".into()]),
    });
    harness.app.poll();
    harness.app.select_live_quality(Some("480p"));
    harness.fake_mut().push(Event::LiveQualities {
        generation: old_link,
        result: Err(listing_failed()),
    });
    harness.app.poll();
    assert_eq!(harness.app.live_qualities(), &LiveQualities::Ready(vec!["480p".into()]));
    assert_eq!(harness.app.live_quality(), Some("480p"));
    assert!(harness.app.enqueue());
    assert_eq!(harness.fake().enqueued()[0].link().as_str(), "https://twitch.tv/two");
    assert_eq!(harness.fake().enqueued()[0].format(), Some("480p"));
    assert_eq!(harness.fake().commands.iter()
        .filter(|c| matches!(c, Command::CancelLiveQualities)).count(), 2);
}

#[test]
fn native_queue_identifies_timed_live_recordings() {
    let mut form = NativeForm::new();
    let harness = Harness::new();
    let (id, _) = identifiers(&harness.root.join("out"));
    let mut job = row(id, LinkKind::Vod, JobState::Queued, Progress::Indeterminate);
    job.link = "https://twitch.tv/example".into();
    job.live_minutes = Some(12);
    form.window.controller().transport_mut().push(Event::Jobs {
        jobs: vec![job],
        active: None,
    });
    form.click("Queue (1)");
    let labels = form.labels();
    assert!(labels.iter().any(|s| s == "Record now, Streamlink, best quality, 12 min"));
    assert!(!labels.iter().any(|s| s.contains("full VOD")));
}

#[test]
fn native_clips_keep_the_downloader_but_not_vod_audio_or_fragments() {
    let mut form = NativeForm::new();
    let generation = form.begin_lookup(VOD);
    form.answer(generation, Ok(formats()));
    assert!(!form.labels().iter().any(|s| s == "Keep fragments"));
    form.click("Advanced options");
    form.click("Fetch");
    form.click("Aria2c");
    form.click("Auto");
    form.click("Same format");
    form.click("Keep fragments");
    form.click("Unlimited");
    form.frame(vec![egui::Event::Text("512".into())]);
    form.click("Download");
    let requests = form.window.controller().transport().enqueued();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].downloader(), twitch_dlp_ui::Downloader::Aria2c);
    assert_eq!(requests[0].audio_policy(), twitch_dlp_ui::AudioPolicy::SameFormat);
    assert!(requests[0].keep_fragments());
    assert_eq!(requests[0].rate_limit(), Some(512));
    let generation = form.begin_lookup(CLIP);
    form.answer(generation, Ok(formats()));
    let labels = form.labels();
    for hidden in ["Advanced options", "Audio policy", "Keep fragments", "Record now", "From start"] {
        assert!(!labels.iter().any(|s| s == hidden));
    }
    assert!(labels.iter().any(|s| s == "Downloader"));
    form.click("Aria2c");
    form.click("Curl");
    form.click("Download");
    let requests = form.window.controller().transport().enqueued();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].link().as_str(), CLIP);
    assert_eq!(requests[1].downloader(), twitch_dlp_ui::Downloader::Curl);
    assert_eq!(requests[1].audio_policy(), twitch_dlp_ui::AudioPolicy::Auto);
    assert!(!requests[1].keep_fragments());
}

#[test]
fn native_link_context_paste_targets_the_link_and_invalidates_lookup() {
    let mut form = NativeForm::new();
    let generation = form.begin_lookup(VOD);
    form.answer(generation, Ok(formats()));
    form.click_with(VOD, egui::PointerButton::Secondary);
    assert_eq!(form.paste_requests, 0);
    form.click("Paste");
    assert_eq!(form.paste_requests, 1);
    form.frame(vec![egui::Event::Paste("987".into())]);
    let app = form.window.controller();
    assert!(app.link_text.contains("987"));
    assert!(matches!(app.lookup, LookupState::Idle));
    assert!(app.selected_format().is_none());
    assert_eq!(app.transport().lookups().len(), 1);
}

#[test]
fn native_collapsed_history_requires_confirmation_and_keeps_pending_records() {
    let mut form = NativeForm::new();
    let harness = Harness::new();
    let (a, b) = identifiers(&harness.root.join("out"));
    let done = row(
        a,
        LinkKind::Vod,
        JobState::Finished { file: harness.root.join("video.mp4") },
        Progress::Indeterminate,
    );
    let pending = row(b, LinkKind::Vod, JobState::Queued, Progress::Indeterminate);
    form.window.controller().saved.records = vec![(&done).into(), (&pending).into()];
    form.click("Queue");
    assert!(!form.labels().iter().any(|s| s == "Open video"));
    assert!((form.text_bounds("History").center().y - form.text_bounds("Clear").center().y).abs() < 5.0);
    form.click("Clear");
    form.click("Cancel");
    assert_eq!(form.window.controller().saved.records.len(), 2);
    form.click("Clear");
    form.click("Clear history");
    assert!(!form.labels().iter().any(|s| s == "History"));
    assert_eq!(form.window.controller().saved.records, [(&pending).into()]);
    assert!(form.window.controller().transport().enqueued().is_empty());
}

#[test]
fn native_previous_session_distinguishes_same_channel_jobs_before_restart() {
    let mut form = NativeForm::new();
    let harness = Harness::new();
    let destination = harness.root.join("out");
    let (a, b) = identifiers(&destination);
    let mut live = row(a, LinkKind::Vod, JobState::Queued, Progress::Indeterminate);
    live.link = "https://twitch.tv/example".into();
    live.destination = destination.display().to_string();
    live.live_minutes = Some(42);
    live.format = Some("480p".into());
    let mut archive = live.clone();
    archive.id = b;
    archive.live_minutes = None;
    archive.rate = Some(512);
    archive.downloader = twitch_dlp_ui::Downloader::Aria2c;
    archive.audio_policy = twitch_dlp_ui::AudioPolicy::SameFormat;
    archive.keep_fragments = true;
    archive.section = Some((60, 120));
    archive.format = Some("720p".into());
    form.window.controller().saved.records = vec![(&live).into(), (&archive).into()];
    form.click("Queue");
    let labels = form.labels();
    assert_eq!(labels.iter().filter(|s| *s == "Restart").count(), 2);
    assert_eq!(labels.iter().filter(|s| *s == &live.link).count(), 2);
    assert!(labels.iter().any(|s| s == "Record now, Streamlink, 480p, 42 min"));
    assert!(labels.iter().any(|s| s == "From start, 720p, 00:01:00–00:02:00, 512 KiB/s, Aria2c, audio: Same format, keep fragments"));
    let app = form.window.controller();
    assert!(app.transport().enqueued().is_empty());
    app.restore_job(0);
    let requests = app.transport().enqueued();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].live_from_now(), Some(42));
    assert_eq!(requests[0].format(), Some("480p"));
}

#[test]
fn native_invalid_duration_and_rate_do_not_enqueue() {
    let mut form = NativeForm::new();
    let generation = form.begin_lookup(VOD);
    form.answer(generation, Ok(formats()));
    form.click("Minutes");
    form.click("Download");
    assert!(form.labels().join(" ").contains("positive whole minutes"));
    form.click("5 min");
    form.click("Unlimited");
    form.frame(vec![egui::Event::Text("0".into())]);
    form.click("Download");
    assert!(form.labels().join(" ").contains("positive rate limit in KiB/s"));
    assert!(form.window.controller().transport().enqueued().is_empty());
    form.replace_text("0", "512");
    form.click("Download");
    let requests = form.window.controller().transport().enqueued();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].rate_limit(), Some(512));
}

fn submitted_minutes_form() -> NativeForm {
    let mut form = NativeForm::new();
    form.size = egui::vec2(1436.0, 776.0);
    form.window.controller().set_destination("/tmp/downloads");
    let generation = form.begin_lookup(VOD);
    form.answer(generation, Ok(formats()));
    form.click("Minutes");
    form.click("15 min");
    form.click("Download");
    let harness = Harness::new();
    let (active, _) = identifiers(&harness.root.join("out"));
    form.set_running(active, Progress::Fragments { done: 37, total: 100 });
    form.labels();
    form
}

#[test]
fn submitted_minutes_draft_keeps_the_complete_active_card_visible() {
    let mut form = submitted_minutes_form();
    let painted = form.frame(vec![]);
    assert!(painted.iter().any(|(s, _)| s == "37%"), "before scroll: {painted:?}");
    for label in ["Download added.", "Cancel download", "37%"] {
        assert!(form.text_bounds(label).bottom() <= form.size.y - 32.0, "{label}");
    }
    let card = form.surface_at(form.text_bounds("VOD: 12345").center());
    assert!(card.bottom() <= form.size.y - 32.0, "{card:?}");
    assert!(form.painted_rects().any(|(rect, fill)| {
        card.contains_rect(rect) && rect.height() <= 8.0
            && fill == form.context.style().visuals.extreme_bg_color
    }));
    form.size.y = 520.0;
    form.labels();
    form.frame_at(0.8, vec![
        egui::Event::PointerMoved(egui::pos2(600.0, 300.0)),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -500.0),
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    // Advance the headless clock so egui can apply smooth wheel scrolling.
    for step in 1..=10 {
        form.frame_at(0.8 + f64::from(step) / 60.0, vec![]);
    }
    assert!(form.text_bounds("37%").bottom() <= form.size.y - 32.0);
}

#[test]
fn single_line_draft_text_is_centered_and_inset() {
    let form = submitted_minutes_form();
    for value in [VOD, "/tmp/downloads", "15", "00:00:00", "Unlimited"] {
        let text = form.text_bounds(value);
        let field = form.surface_at(text.center());
        assert!((text.center().y - field.center().y).abs() <= 1.0, "{value}: {text:?} in {field:?}");
        assert!(text.left() - field.left() >= 8.0, "{value}: {text:?} in {field:?}");
    }
}

#[test]
fn native_download_fits_with_a_trim_and_active_job_at_supported_window_sizes() {
    for size in [egui::vec2(1280.0, 800.0), egui::vec2(960.0, 760.0)] {
        let mut form = NativeForm::new();
        form.size = size;
        let harness = Harness::new();
        let destination = harness.root.join("out");
        form.window
            .controller()
            .set_destination(&destination.display().to_string());
        let generation = form.begin_lookup(VOD);
        form.answer(generation, Ok(formats()));
        form.click("Trim");
        let (active, _) = identifiers(&destination);
        form.set_running(
            active,
            Progress::Fragments {
                done: 37,
                total: 100,
            },
        );
        let labels = form.labels();
        for label in [
            "Twitch link",
            "Start",
            "End",
            "Destination folder",
            "Browse…",
            "Download",
            "Active download",
            "Cancel download",
        ] {
            assert!(labels.iter().any(|text| text == label), "{size:?}: {label}");
            let bounds = form.text_bounds(label);
            assert!(
                bounds.top() >= 0.0 && bounds.bottom() <= size.y - 32.0,
                "{size:?}: {label} is clipped by the window: {bounds:?}"
            );
        }
    }
}

#[test]
fn native_unavailable_archive_keeps_real_details_in_both_channel_modes() {
    let mut form = NativeForm::new();
    let generation = form.begin_lookup("https://twitch.tv/example");
    form.answer(generation, Err(problem(ProblemKind::Unavailable, "No archive")));
    form.window.controller().transport_mut().push(Event::Metadata {
        generation,
        metadata: app::controller::Metadata {
            title: Some("Channel broadcast".into()),
            streamer: Some("Test channel".into()),
            date: Some("2026-05-10".into()),
            duration: Some(60),
        },
    });
    for mode in ["From start", "Record now"] {
        form.click(mode);
        let labels = form.labels();
        for value in ["Channel broadcast", "Test channel", "2026-05-10", "00:01:00"] {
            assert!(labels.iter().any(|s| s == value), "{mode}: missing {value}");
        }
        assert_eq!(form.images, 1);
        assert_eq!(labels.iter().any(|s| s == "Streamlink"), mode == "Record now");
    }
}

#[test]
fn native_trim_hides_the_rail_until_the_range_fits_the_vod() {
    let mut form = NativeForm::new();
    let generation = form.begin_lookup(VOD);
    form.answer(generation, Ok(formats()));
    form.window.controller().transport_mut().push(Event::Metadata {
        generation,
        metadata: app::controller::Metadata { duration: Some(60), ..Default::default() },
    });
    form.click("Trim");
    form.replace_text("00:00:00", "01:30");
    form.replace_text("00:01:00", "02:00");
    let rail_visible = |form: &NativeForm| form.shapes.iter().any(|shape| matches!(shape,
        Shape::LineSegment { stroke, .. } if stroke.width == 6.0
            && stroke.color == egui::Color32::from_rgb(229, 215, 255)
    ));
    let warning = "Choose a range within the VOD duration (00:01:00).";
    let labels = form.labels();
    assert_eq!(form.window.controller().start, "01:30");
    assert_eq!(form.window.controller().end, "02:00");
    assert!(!rail_visible(&form));
    assert!(labels.iter().any(|s| s == warning));
    form.click("Download");
    let labels = form.labels();
    assert!(form.window.controller().transport().enqueued().is_empty());
    assert!(labels.iter().any(|s| s == warning));
    assert!(!labels.iter().any(|s| s.starts_with("Enter an end time")));
    form.replace_text("01:30", "00:30");
    form.labels();
    assert!(!rail_visible(&form));
    form.replace_text("02:00", "01:00");
    assert!(!form.labels().iter().any(|s| s == warning));
    assert!(rail_visible(&form));
}

#[test]
fn native_vod_details_and_trim_follow_reported_duration() {
    let mut form = NativeForm::new();
    form.size = egui::vec2(1436.0, 776.0);
    let generation = form.begin_lookup(VOD);
    form.answer(generation, Ok(formats()));
    form.click("Trim");
    assert!(form.labels().iter().any(|s| s == "HH:MM:SS"));
    form.window.controller().transport_mut().push(Event::Metadata {
        generation,
        metadata: app::controller::Metadata {
            title: Some("A day in the park".into()),
            streamer: Some("Test channel".into()),
            date: Some("2026-05-10".into()),
            duration: Some(4000),
        },
    });
    let labels = form.labels();
    for value in ["A day in the park", "Test channel", "2026-05-10", "01:06:40"] {
        assert!(labels.iter().any(|s| s == value), "missing {value}");
    }
    assert_eq!(form.images, 1);
    assert_eq!(form.window.controller().start, "00:00:00");
    assert_eq!(form.window.controller().end, "01:06:40");
    form.replace_text("00:00:00", "00:16:40");
    form.replace_text("01:06:40", "00:50:00");
    form.labels();
    let segment = |color| {
        form.shapes.iter().find_map(|shape| match shape {
            Shape::LineSegment { points, stroke } if stroke.width == 6.0 && stroke.color == color => Some(*points),
            _ => None,
        }).expect("timeline segment")
    };
    let [left, right] = segment(egui::Color32::from_rgb(229, 215, 255));
    let [start, end] = segment(egui::Color32::from_rgb(145, 70, 255));
    assert!(start.distance(left.lerp(right, 0.25)) < 1.0);
    assert!(end.distance(left.lerp(right, 0.75)) < 1.0);
    for pos in [left, right] {
        for pressed in [true, false] {
            form.frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            }]);
        }
    }
    assert_eq!(form.window.controller().start, "00:00:00");
    assert_eq!(form.window.controller().end, "01:06:40");
    let harness = Harness::new();
    let (active, _) = identifiers(&harness.root.join("out"));
    form.set_running(active, Progress::Fragments { done: 1, total: 3 });
    form.labels();
    assert!(form.text_bounds("Cancel download").bottom() <= form.size.y - 32.0);
}

#[test]
fn native_download_shows_only_current_draft_options_and_never_invents_ready_metadata() {
    let mut form = NativeForm::new();
    let assert_hidden = |labels: Vec<String>| {
        for hidden in [
            "Quality",
            "Destination folder",
            "Download",
            "Thumbnail unavailable",
        ] {
            assert!(
                !labels.iter().any(|label| label == hidden),
                "{hidden} should be hidden: {labels:?}"
            );
        }
    };
    assert_hidden(form.labels());
    assert!(!form.labels().join("\n").contains("Looking up media"));
    assert_eq!(form.images, 1, "only the navigation logo before lookup");
    let generation = form.begin_lookup(VOD);
    let loading = form.labels();
    assert_eq!(
        form.images, 2,
        "the inline loading status adds the app logo"
    );
    assert!(loading.join("\n").contains("Checking available qualities"));
    assert_hidden(loading);
    form.answer(generation, Ok(formats()));
    let labels = form.labels();
    for visible in ["Quality", "Destination folder", "Full VOD"] {
        assert!(
            labels.iter().any(|label| label == visible),
            "{visible} should be visible: {labels:?}"
        );
    }
    assert!(labels.iter().any(|label| label == "Download"));
    let labels = labels.join("\n");
    assert!(!labels.contains("Thumbnail unavailable"));
    assert!(!labels.contains("VOD #12345"));
    assert_eq!(form.images, 1, "only the navigation logo after lookup");
    assert!(!labels.contains("Start"));
    assert_eq!(form.window.controller().extent(), Extent::Full);
    form.click("Trim");
    assert!(form.labels().iter().any(|text| text == "Start"));
    form.window.controller().set_range("00:25:00", "00:15:00");
    form.click("Download");
    assert!(
        form.labels()
            .join("\n")
            .contains("Enter an end time after the start.")
    );
    assert!(form.window.controller().transport().enqueued().is_empty());

    let generation = form.begin_lookup(TRACKER);
    assert_hidden(form.labels());
    form.answer(generation, Err(listing_failed()));
    assert_hidden(form.labels());
    form.click("Best available");
    let labels = form.labels().join("\n");
    assert!(labels.contains("Destination folder"));
    assert!(!labels.contains("Thumbnail unavailable"));
    assert_eq!(form.window.controller().extent(), Extent::Full);
    assert!(form.window.controller().can_enqueue());
    form.click("Download");
    let requests = form.window.controller().transport().enqueued();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].link().as_str(), TRACKER);
    assert!(requests[0].format().is_none());
    assert!(requests[0].section().is_none());
    let labels = form.labels().join("\n");
    assert!(labels.contains("Download added."), "{labels}");
    assert!(!labels.contains("Check Queue"), "{labels}");

    let generation = form.begin_lookup(CLIP);
    form.answer(generation, Ok(formats()));
    let labels = form.labels().join("\n");
    assert!(labels.contains("Full clip"));
    assert!(!labels.contains("Trim"));
}

#[test]
fn native_progress_unavailable_uses_a_small_indicator_beside_dark_text_without_a_bar() {
    let mut form = NativeForm::new();
    let harness = Harness::new();
    let (active, _) = identifiers(&harness.root.join("out"));
    form.set_running(active, Progress::Indeterminate);
    for page in ["New Download", "Queue"] {
        if page == "Queue" {
            form.click("Queue (1)");
        }
        let labels = form.labels();
        assert!(!labels.iter().any(|text| text.contains('%')), "{page}");
        let label = form.text_bounds("Progress unavailable");
        let card = form.surface_at(form.text_bounds("VOD: 12345").center());
        let track = form.context.style().visuals.extreme_bg_color;
        let meta = form.text_bounds("Best available, full VOD");
        let action = form.text_bounds("Cancel download");
        assert!(
            !form.painted_rects().any(|(rect, fill)| {
                card.contains_rect(rect)
                    && (meta.bottom()..action.top()).contains(&rect.center().y)
                    && fill == track
            }),
            "{page}: unreported progress must not have a bar"
        );
        let spinner = form
            .shapes
            .iter()
            .find_map(|shape| match shape {
                Shape::Path(path) => {
                    let bounds =
                        egui::Rect::from_points(&path.points).expand(path.stroke.width / 2.0);
                    (card.contains_rect(bounds) && bounds.y_range().contains(label.center().y))
                        .then_some(bounds)
                }
                _ => None,
            })
            .expect("missing spinner beside progress label");
        assert!(
            spinner.width() <= 16.0 && spinner.height() <= 16.0,
            "{page}: {spinner:?}"
        );
        assert!(
            spinner.right() < label.left(),
            "{page}: {spinner:?} overlaps {label:?}"
        );
        assert_progress_text_is_dark(&form, "Progress unavailable");
    }
}

#[test]
fn native_reported_progress_keeps_the_percentage_outside_a_thin_card_bounded_bar() {
    let mut form = NativeForm::new();
    let harness = Harness::new();
    let (active, _) = identifiers(&harness.root.join("out"));
    form.set_running(
        active,
        Progress::Fragments {
            done: 37,
            total: 100,
        },
    );
    for page in ["New Download", "Queue"] {
        if page == "Queue" {
            form.click("Queue (1)");
            form.size.x = 560.0;
        }
        let labels = form.labels();
        assert!(
            !labels.iter().any(|text| text == "Progress unavailable"),
            "{page}"
        );
        let label = form.text_bounds("37%");
        let card = form.surface_at(form.text_bounds("VOD: 12345").center());
        let visuals = &form.context.style().visuals;
        let progress_rect = |color| {
            form.painted_rects()
                .find_map(|(rect, fill)| {
                    (fill == color && card.contains_rect(rect) && rect.height() <= 8.0)
                        .then_some(rect)
                })
                .expect("missing progress rectangle inside the card")
        };
        let track = progress_rect(visuals.extreme_bg_color);
        assert!(
            !track.intersects(label),
            "{page}: {track:?} overlaps {label:?}"
        );
        assert!(track.height() <= 8.0, "{page}: {track:?}");
        let fill = progress_rect(egui::Color32::from_rgb(0x91, 0x46, 0xff));
        assert!(
            track.contains_rect(fill) && !fill.intersects(label),
            "{page}"
        );
        assert!((fill.width() / track.width() - 0.37).abs() < 0.01, "{page}");
        assert_progress_text_is_dark(&form, "37%");
    }
    form.click("Cancel download");
    assert_eq!(
        form.window
            .controller()
            .transport()
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Cancel(id) if *id == active))
            .count(),
        1
    );
    let labels = form.labels();
    assert!(labels.iter().any(|text| text == "Cancelled"));
    assert!(
        !labels
            .iter()
            .any(|text| text == "Cancel download" || text == "37%")
    );
}

fn assert_progress_text_is_dark(form: &NativeForm, label: &str) {
    let ink = form.context.style().visuals.strong_text_color();
    assert!(
        form.shapes.iter().any(|shape| match shape {
            Shape::Text(text) if text.galley.text() == label => {
                text.galley.job.sections.iter().all(|section| {
                    section.format.color == ink
                        || (section.format.color == egui::Color32::PLACEHOLDER
                            && text.fallback_color == ink)
                })
            }
            _ => false,
        }),
        "{label} should use the theme's dark foreground"
    );
}

#[test]
fn native_download_footer_aligns_the_action_and_contains_submission_feedback() {
    let mut form = NativeForm::new();
    let harness = Harness::new();
    let destination = harness.root.join("out");
    let destination = destination.to_str().unwrap();
    form.window.controller().set_destination(destination);
    let generation = form.begin_lookup(VOD);
    form.answer(generation, Ok(formats()));
    for width in [1280.0, 560.0] {
        form.size.x = width;
        form.labels();
        let field = form.surface_at(form.text_bounds(destination).center());
        let browse = form.surface_at(form.text_bounds("Browse…").center());
        let action_label = form.text_bounds("Download");
        let action = form.surface_at(action_label.center());
        assert!(
            (action_label.center().x - action.center().x).abs() <= 4.0,
            "{width}: Download label should be centered in {action:?}, got {action_label:?}"
        );
        assert!(
            action.left() > field.left() + 40.0 && (action.right() - browse.right()).abs() <= 2.0,
            "{width}: action {action:?} should be compact and right-aligned to the destination row"
        );
        assert!(
            action.top() > browse.bottom() && action.top() - browse.bottom() <= 30.0,
            "{width}: action {action:?}, browse {browse:?}"
        );
    }
    form.size.x = 1280.0;
    form.click("Trim");
    form.window.controller().set_range("00:25:00", "00:15:00");
    form.click("Download");
    form.labels();
    let button = form.surface_at(form.text_bounds("Download").center());
    let error = form.text_bounds("Enter an end time after the start. Use HH:MM:SS.");
    assert!(error.top() > button.bottom());
    assert!(form.window.controller().transport().enqueued().is_empty());
    form.click("Full VOD");
    form.click("Download");
    form.labels();
    let button = form.surface_at(form.text_bounds("Download").center());
    let confirmation = form.text_bounds("Download added.");
    assert!(confirmation.top() > button.bottom());
    assert_eq!(form.window.controller().transport().enqueued().len(), 1);
}

#[test]
fn native_pause_and_resume_follow_worker_snapshots_on_both_pages() {
    let mut form = NativeForm::new();
    let harness = Harness::new();
    let (id, _) = identifiers(&harness.root.join("out"));
    form.set_running(id, Progress::Indeterminate);
    form.click("Pause");
    assert!(matches!(
        form.window.controller().transport().commands.last(),
        Some(Command::Pause(job)) if *job == id
    ));
    assert!(!form.labels().iter().any(|text| text == "Paused"));
    let paused = Event::Jobs {
        jobs: vec![row(id, LinkKind::Vod, JobState::Paused, Progress::Indeterminate)],
        active: Some(id),
    };
    form.window.controller().transport_mut().push(paused);
    let labels = form.labels();
    for label in ["Paused", "Resume", "Cancel download"] {
        assert!(labels.iter().any(|text| text == label));
    }
    assert!(!form.window.controller().discard_job(id));
    assert!(form.window.controller().needs_confirmation());
    form.click("Queue (1)");
    form.click("Resume");
    assert!(matches!(
        form.window.controller().transport().commands.last(),
        Some(Command::Resume(job)) if *job == id
    ));
    assert!(form.labels().iter().any(|text| text == "Paused"));
    form.set_running(id, Progress::Indeterminate);
    form.click("Pause");
    assert!(matches!(
        form.window.controller().transport().commands.last(),
        Some(Command::Pause(job)) if *job == id
    ));
    form.window.controller().transport_mut().push(Event::Jobs {
        jobs: vec![row(id, LinkKind::Vod, JobState::Paused, Progress::Indeterminate)],
        active: Some(id),
    });
    form.click("Cancel download");
    assert!(matches!(
        form.window.controller().transport().commands.last(),
        Some(Command::Cancel(job)) if *job == id
    ));
}

#[test]
fn native_transfer_shows_only_measured_values_for_the_active_job() {
    use twitch_dlp_ui::Transfer;

    let mut form = NativeForm::new();
    let harness = Harness::new();
    let (id, next) = identifiers(&harness.root.join("out"));
    form.set_running(id, Progress::Indeterminate);
    let sample = Transfer {
        bytes: Some(2 * 1024 * 1024),
        bytes_per_second: Some(512 * 1024),
        eta_seconds: Some(65),
    };
    form.window.controller().transport_mut().push(Event::Transfer { id, transfer: sample });
    let labels = form.labels().join(" ");
    for value in ["2.0 MiB", "512.0 KiB/s", "Time left 01:05"] {
        assert!(labels.contains(value), "{labels}");
    }
    assert!(!labels.contains('%'));
    form.click("Queue (1)");
    assert!(form.labels().join(" ").contains("512.0 KiB/s"));
    form.window.controller().transport_mut().push(Event::Jobs {
        jobs: vec![row(id, LinkKind::Vod, JobState::Paused, Progress::Indeterminate)],
        active: Some(id),
    });
    let labels = form.labels().join(" ");
    assert!(labels.contains("2.0 MiB"));
    assert!(!labels.contains("KiB/s") && !labels.contains("Time left"));
    form.set_running(next, Progress::Indeterminate);
    form.window.controller().transport_mut().push(Event::Transfer { id, transfer: sample });
    let labels = form.labels().join(" ");
    assert!(!labels.contains("MiB") && !labels.contains("KiB/s") && !labels.contains("Time left"));
}

#[test]
fn native_download_shows_and_cancels_the_active_job_without_opening_queue() {
    let mut form = NativeForm::new();
    let harness = Harness::new();
    let (active, waiting) = identifiers(&harness.root.join("out"));
    let mut running = row(
        active,
        LinkKind::Vod,
        JobState::Running,
        Progress::Indeterminate,
    );
    running.format = Some("480p30".to_owned());
    let mut queued = row(
        waiting,
        LinkKind::Clip,
        JobState::Queued,
        Progress::Indeterminate,
    );
    queued.link = CLIP.to_owned();

    assert!(!form.labels().iter().any(|text| text == "Active download"));
    form.click("https://www.twitch.tv/videos/…");
    form.window.controller().transport_mut().push(Event::Jobs {
        jobs: vec![running.clone(), queued.clone()],
        active: Some(active),
    });
    let wide = form.frame(vec![egui::Event::Text(TRACKER.to_owned())]);
    assert_eq!(
        form.window.controller().link_text,
        TRACKER,
        "the draft keeps keyboard focus"
    );
    let position = |labels: &[(String, egui::Pos2)], text: &str| {
        labels
            .iter()
            .find(|(label, _)| label == text)
            .unwrap_or_else(|| panic!("missing {text}: {labels:?}"))
            .1
    };
    let draft = position(&wide, "Twitch link");
    let card = position(&wide, "Active download");
    assert!(
        card.y > draft.y + 150.0 && (card.x - draft.x).abs() < 100.0,
        "draft {draft:?}, active section {card:?}"
    );
    for text in [
        "VOD: 12345",
        "Downloading",
        "480p30, full VOD",
        "Progress unavailable",
        "Cancel download",
    ] {
        position(&wide, text);
    }
    assert!(
        !wide
            .iter()
            .any(|(text, _)| text.contains('%') || text.contains("ExampleClip"))
    );

    form.size.x = 760.0;
    running.progress = Progress::Fragments {
        done: 37,
        total: 100,
    };
    form.window.controller().transport_mut().push(Event::Jobs {
        jobs: vec![running, queued.clone()],
        active: Some(active),
    });
    let compact = form.frame(vec![]);
    let draft = position(&compact, "Twitch link");
    let card = position(&compact, "Active download");
    assert!(
        card.y > draft.y + 40.0 && (card.x - draft.x).abs() < 100.0,
        "draft: {draft:?}, card: {card:?}; {compact:?}"
    );
    position(&compact, "37%");
    form.click("Cancel download");
    assert!(
        form.window
            .controller()
            .transport()
            .commands
            .iter()
            .any(|command| matches!(command, Command::Cancel(id) if *id == active))
    );
    let stopping = form.labels();
    assert!(stopping.iter().any(|text| text == "Stopping"));
    assert!(
        !stopping
            .iter()
            .any(|text| text == "Cancel download" || text == "Discard partial files")
    );
    form.window.controller().transport_mut().push(Event::Jobs {
        jobs: vec![queued],
        active: None,
    });
    let idle = form.labels();
    assert!(idle.iter().any(|text| text == "Twitch link"));
    assert!(
        !idle
            .iter()
            .any(|text| text == "Active download" || text == "Cancel download")
    );
}

#[test]
fn native_queue_clear_terminal_keeps_rows_until_the_worker_snapshot() {
    let mut form = NativeForm::new();
    form.click("Queue");
    let harness = Harness::new();
    let (active, failed) = identifiers(&harness.root.join("out"));
    let running = row(
        active,
        LinkKind::Vod,
        JobState::Running,
        Progress::Indeterminate,
    );
    let mut failure = row(
        failed,
        LinkKind::Vod,
        JobState::Failed {
            problem: listing_failed(),
        },
        Progress::Indeterminate,
    );
    failure.resumable = true;
    form.window.controller().transport_mut().push(Event::Jobs {
        jobs: vec![running.clone(), failure],
        active: Some(active),
    });
    let labels = form.labels().join("\n");
    assert!(labels.contains("Retry and Resume actions are removed"));
    assert!(labels.contains("No files are deleted"));
    form.click("Clear finished, failed, and cancelled entries");
    assert!(
        form.window
            .controller()
            .transport()
            .commands
            .iter()
            .any(|command| matches!(command, Command::ClearTerminal))
    );
    assert!(form.labels().iter().any(|text| text == "Resume"));
    form.window.controller().transport_mut().push(Event::Jobs {
        jobs: vec![running],
        active: Some(active),
    });
    let labels = form.labels();
    assert!(labels.iter().any(|text| text == "Cancel download"));
    assert!(
        !labels
            .iter()
            .any(|text| text == "Resume" || text.starts_with("Clear finished"))
    );
}

#[test]
fn verification_decides_whether_the_form_is_usable() {
    let mut harness = Harness::new();
    assert_eq!(harness.fake().verifications(), 1);
    assert!(matches!(harness.app.engine, EngineStatus::Verifying));
    assert!(!harness.app.can_lookup());
    harness.app.lookup();
    assert!(harness.fake().lookups().is_empty());

    harness.ready();
    assert_eq!(
        harness.app.engine,
        EngineStatus::Ready {
            version: "0.6.8".to_owned(),
            ffmpeg: true,
        }
    );
    assert!(harness.app.can_lookup());
    harness.app.lookup();

    let mut broken = Harness::new();
    broken.fake_mut().push(Event::Verified {
        version: Err(problem(ProblemKind::Engine, "Could not start engine")),
        vod: Ok(()),
        recovery: None,
    });
    broken.app.poll();
    assert!(matches!(broken.app.engine, EngineStatus::Failed(_)));
    assert!(!broken.app.can_lookup());
    broken.app.edit_link(VOD);
    broken.app.lookup();
    assert!(broken.fake().lookups().is_empty());
}

#[test]
fn vod_downloads_need_ffmpeg_but_clips_do_not() {
    let mut harness = Harness::new();
    harness.ready_without_ffmpeg();
    assert_eq!(
        harness.app.engine,
        EngineStatus::Ready {
            version: "0.6.8".to_owned(),
            ffmpeg: false,
        }
    );
    harness.formats(VOD);
    assert!(!harness.app.enqueue());
    assert!(harness.fake().enqueued().is_empty());
    assert!(
        harness
            .app
            .notice
            .as_deref()
            .is_some_and(|notice| notice.contains("FFmpeg"))
    );

    harness.formats(CLIP);
    assert!(harness.app.enqueue());
    let requests = harness.fake().enqueued();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].link().kind(), LinkKind::Clip);
}

#[test]
fn a_listing_failure_offers_the_automatic_mode_only_after_a_choice() {
    let mut harness = Harness::new();
    harness.ready();
    let generation = harness.lookup(VOD);
    harness.fake_mut().push(Event::Formats {
        generation,
        result: Err(listing_failed()),
    });
    harness.app.poll();
    assert!(matches!(harness.app.lookup, LookupState::ListingFailed(_)));
    assert!(!harness.app.best_available());
    assert!(!harness.app.enqueue());

    assert!(harness.app.choose_best_available());
    assert!(harness.app.best_available());
    assert!(harness.app.enqueue());
    let requests = harness.fake().enqueued();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].format(), None);

    let mut unavailable = Harness::new();
    unavailable.ready();
    let generation = unavailable.lookup(VOD);
    unavailable.fake_mut().push(Event::Formats {
        generation,
        result: Err(problem(ProblemKind::Unavailable, "Video is unavailable")),
    });
    unavailable.app.poll();
    assert!(matches!(
        unavailable.app.lookup,
        LookupState::Unavailable(_)
    ));
    assert!(!unavailable.app.choose_best_available());
    assert!(!unavailable.app.best_available());
    assert!(!unavailable.app.enqueue());
    assert!(unavailable.fake().enqueued().is_empty());

    let mut engine = Harness::new();
    engine.ready();
    let generation = engine.lookup(VOD);
    engine.fake_mut().push(Event::Formats {
        generation,
        result: Err(problem(ProblemKind::Engine, "Could not start engine")),
    });
    engine.app.poll();
    assert!(matches!(engine.app.lookup, LookupState::EngineFailed(_)));
    assert!(!engine.app.choose_best_available());

    let mut link = Harness::new();
    link.ready();
    let generation = link.lookup(VOD);
    link.fake_mut().push(Event::Formats {
        generation,
        result: Err(problem(ProblemKind::Link, "Wrong link")),
    });
    link.app.poll();
    assert!(matches!(link.app.lookup, LookupState::LinkFailed(_)));
}

#[test]
fn a_result_for_an_edited_link_is_discarded() {
    let mut harness = Harness::new();
    harness.ready();
    let generation = harness.lookup(VOD);
    harness.app.edit_link(CLIP);
    harness.fake_mut().push(Event::Formats {
        generation,
        result: Ok(formats()),
    });
    harness.app.poll();
    assert!(matches!(harness.app.lookup, LookupState::Idle));
    assert!(harness.app.formats.is_empty());
    assert!(harness.app.selected_format().is_none());
    assert!(!harness.app.enqueue());
}

#[test]
fn ranges_belong_to_vods_and_must_move_forward() {
    let mut harness = Harness::new();
    harness.ready();
    harness.formats(CLIP);
    harness.app.set_extent(Extent::Range);
    assert_eq!(harness.app.extent(), Extent::Full);
    assert!(harness.app.enqueue());
    assert!(harness.fake().enqueued()[0].section().is_none());

    let mut vod = Harness::new();
    vod.ready();
    vod.formats(VOD);
    vod.app.set_extent(Extent::Range);
    assert_eq!(vod.app.extent(), Extent::Range);
    vod.app.set_range("00:15:00", "00:25:00");
    assert!(vod.app.enqueue());
    let section = vod.fake().enqueued()[0].section().cloned().unwrap();
    assert_eq!(section.start_seconds(), 900);
    assert_eq!(section.end_seconds(), 1500);

    let mut backwards = Harness::new();
    backwards.ready();
    backwards.formats(VOD);
    backwards.app.set_extent(Extent::Range);
    backwards.app.set_range("00:25:00", "00:15:00");
    assert!(!backwards.app.enqueue());
    assert!(backwards.fake().enqueued().is_empty());
    assert!(
        backwards
            .app
            .section_problem
            .as_deref()
            .is_some_and(|detail| detail.contains("end after its start"))
    );
}

#[test]
fn closing_waits_for_confirmation_and_for_the_worker_to_stop() {
    let mut harness = Harness::new();
    harness.ready();
    harness.enqueue_vod();
    assert!(harness.app.needs_confirmation());
    harness.app.request_close();
    assert_eq!(harness.app.close, CloseState::Confirming);
    assert!(harness.fake().shutdowns() == 0);
    assert!(!harness.app.is_closing());

    harness.app.cancel_close();
    assert_eq!(harness.app.close, CloseState::Open);
    assert!(harness.app.needs_confirmation());

    harness.app.request_close();
    harness.app.confirm_close();
    assert_eq!(harness.app.close, CloseState::Closing);
    assert_eq!(harness.fake().shutdowns(), 1);
    assert!(!harness.app.take_exit());

    harness.fake_mut().push(Event::Closed);
    harness.app.poll();
    assert!(harness.app.is_closing());
    assert!(harness.app.take_exit());
    assert!(!harness.app.take_exit());

    let mut idle = Harness::new();
    idle.ready();
    assert!(!idle.app.needs_confirmation());
    idle.app.request_close();
    assert_eq!(idle.app.close, CloseState::Closing);
    assert_eq!(idle.fake().shutdowns(), 1);
}

fn row(id: JobId, kind: LinkKind, state: JobState, progress: Progress) -> JobView {
    let can_retry = matches!(state, JobState::Failed { .. } | JobState::Cancelled);
    JobView {
        id,
        live_minutes: None,
        downloader: twitch_dlp_ui::Downloader::Fetch,
        audio_policy: twitch_dlp_ui::AudioPolicy::Auto,
        keep_fragments: false,
        staging_name: None,
        filename: None,
        wait_minutes: None,
        retrying: false,
        link: VOD.to_owned(),
        destination: String::new(),
        rate: None,
        kind,
        format: None,
        section: None,
        state,
        progress,
        resumable: false,
        can_retry,
    }
}

/// Two real identifiers, taken from a queue that never starts the engine.
fn identifiers(destination: &std::path::Path) -> (JobId, JobId) {
    let mut queue = Queue::new(Engine::new("/nonexistent/twitch-dlp"));
    let first = queue
        .enqueue(Request::new(Link::parse(VOD).unwrap(), destination))
        .unwrap();
    let second = queue
        .enqueue(Request::new(Link::parse(CLIP).unwrap(), destination))
        .unwrap();
    (first, second)
}

#[test]
fn queue_snapshots_never_invent_progress_and_expose_job_actions() {
    let mut harness = Harness::new();
    harness.ready();
    let (first, second) = identifiers(&harness.root.join("out"));
    harness.fake_mut().push(Event::Jobs {
        jobs: vec![
            row(
                first,
                LinkKind::Vod,
                JobState::Running,
                Progress::Indeterminate,
            ),
            row(
                second,
                LinkKind::Clip,
                JobState::Queued,
                Progress::Indeterminate,
            ),
        ],
        active: Some(first),
    });
    harness.app.poll();
    assert_eq!(harness.app.jobs.len(), 2);
    assert_eq!(harness.app.jobs[0].progress.percent(), None);
    assert!(matches!(harness.app.jobs[0].state, JobState::Running));
    assert!(matches!(harness.app.jobs[1].state, JobState::Queued));
    assert!(harness.app.needs_confirmation());
    assert_eq!(harness.app.active, Some(first));

    assert!(harness.app.cancel_job(second));
    assert!(!harness.app.cancel_job(second));

    harness.fake_mut().push(Event::Jobs {
        jobs: vec![row(
            first,
            LinkKind::Vod,
            JobState::Failed {
                problem: listing_failed(),
            },
            Progress::Indeterminate,
        )],
        active: None,
    });
    harness.app.poll();
    assert!(harness.app.retry_job(first));
    harness.fake_mut().push(Event::Jobs {
        jobs: vec![row(
            first,
            LinkKind::Vod,
            JobState::Cancelled,
            Progress::Indeterminate,
        )],
        active: None,
    });
    harness.app.poll();
    assert!(harness.app.discard_job(first));
}

#[test]
fn settings_build_the_engine_command_line() {
    let plain = EngineSettings::new("/usr/bin/twitch-dlp");
    assert_eq!(
        plain.launch().unwrap(),
        ("/usr/bin/twitch-dlp".to_owned(), Vec::new())
    );

    let mut pinned = EngineSettings::new("/usr/bin/twitch-dlp");
    pinned.node = "26.13.0".to_owned();
    assert_eq!(
        pinned.launch().unwrap(),
        (
            "mise".to_owned(),
            vec![
                "exec".to_owned(),
                "node@26.13.0".to_owned(),
                "--".to_owned(),
                "/usr/bin/twitch-dlp".to_owned()
            ]
        )
    );
    let mut invalid = EngineSettings::new("/usr/bin/twitch-dlp");
    invalid.node = "26; rm -rf ~".to_owned();
    assert!(invalid.engine().is_none());
    assert!(invalid.node_problem().is_some());

    assert_eq!(
        engine_settings_from(Vec::new(), None).executable,
        "twitch-dlp"
    );
    assert_eq!(
        engine_settings_from(Vec::new(), Some("/opt/engine".to_owned())).executable,
        "/opt/engine"
    );
    assert_eq!(
        engine_settings_from(
            vec!["--engine".to_owned(), "/cli/engine".to_owned()],
            Some("/opt/engine".to_owned())
        )
        .executable,
        "/cli/engine"
    );
}

#[test]
fn the_worker_verifies_and_lists_formats_for_both_link_kinds() {
    let (root, mut app) = service_app("service", "exit 3");
    wait(&mut app, |app| {
        matches!(app.engine, EngineStatus::Ready { .. })
    });

    for address in [TRACKER, CLIP] {
        app.edit_link(address);
        app.lookup();
        wait(&mut app, |app| matches!(app.lookup, LookupState::Ready));
        assert_eq!(app.formats.len(), 1);
        assert_eq!(app.formats[0].id, "1080p60");
    }

    app.request_close();
    wait(&mut app, |app| app.take_exit());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_worker_downloads_a_clip_into_the_destination() {
    let (root, mut app) = service_app("download", "printf 'clip-body' > \"$out\"");
    wait(&mut app, |app| {
        matches!(app.engine, EngineStatus::Ready { .. })
    });
    app.edit_link(CLIP);
    app.lookup();
    wait(&mut app, |app| matches!(app.lookup, LookupState::Ready));
    assert!(app.enqueue());
    wait(&mut app, |app| {
        app.jobs
            .iter()
            .any(|job| matches!(job.state, JobState::Finished { .. }))
    });

    let published = root.join("out").join("ExampleClip.mp4");
    assert_eq!(fs::read_to_string(&published).unwrap(), "clip-body");
    assert!(
        !app.needs_confirmation(),
        "a finished download does not block closing"
    );
    app.request_close();
    wait(&mut app, |app| app.take_exit());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn the_worker_clear_terminal_preserves_files_and_serial_queue_order() {
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let (root, worker_app) = service_app(
        "clear",
        r#"
case "$1" in
  *FinishedClip) printf 'published' > "$out" ;;
  *FailedClip) printf 'partial' > "$out.part"; exit 3 ;;
  *ActiveClip) while :; do sleep 0.1; done ;;
  *) exit 3 ;;
esac
"#,
    );
    let scratch = Scratch(root);
    let mut app = worker_app;
    let destination = scratch.0.join("out");
    let send_clip = |app: &mut App<Service>, name: &str| {
        app.transport_mut().send(Command::Enqueue {
            request: Request::new(
                Link::parse(&format!("https://clips.twitch.tv/{name}")).unwrap(),
                &destination,
            ),
        });
    };
    wait(&mut app, |app| {
        matches!(app.engine, EngineStatus::Ready { .. })
    });
    for name in [
        "FinishedClip",
        "FailedClip",
        "ActiveClip",
        "CancelledClip",
        "DiscardedClip",
        "WaitingClip",
    ] {
        send_clip(&mut app, name);
    }
    wait(&mut app, |app| {
        app.jobs.len() == 6 && app.active == Some(app.jobs[2].id)
    });
    assert!(matches!(app.jobs[0].state, JobState::Finished { .. }));
    assert!(matches!(app.jobs[1].state, JobState::Failed { .. }));
    let removed = [0, 1, 3, 4].map(|index| app.jobs[index].id);
    let active = app.jobs[2].id;
    let waiting = app.jobs[5].id;
    let partial = destination
        .join(".twitch-dlp-ui")
        .join(format!("FailedClip-{}", removed[1]))
        .join("download.mp4.part");
    assert_eq!(fs::read_to_string(&partial).unwrap(), "partial");

    let worker = app.transport_mut();
    worker.send(Command::Cancel(removed[2]));
    worker.send(Command::Cancel(removed[3]));
    worker.send(Command::Discard(removed[3]));
    worker.send(Command::Cancel(waiting));
    wait(&mut app, |app| {
        matches!(app.jobs[3].state, JobState::Cancelled)
            && matches!(app.jobs[4].state, JobState::Discarded)
            && matches!(app.jobs[5].state, JobState::Cancelled)
    });

    let worker = app.transport_mut();
    worker.send(Command::Retry(waiting));
    worker.send(Command::ClearTerminal);
    worker.send(Command::ClearTerminal);
    worker.send(Command::Retry(removed[1]));
    send_clip(&mut app, "AfterClearClip");
    wait(&mut app, |app| {
        app.jobs
            .iter()
            .any(|job| job.link.ends_with("/AfterClearClip"))
    });
    assert_eq!(
        app.jobs.len(),
        3,
        "only active, waiting, and new work remain"
    );
    assert_eq!(app.active, Some(active));
    assert_eq!(app.jobs[0].id, active);
    assert!(matches!(app.jobs[0].state, JobState::Running));
    assert_eq!(app.jobs[1].id, waiting);
    assert!(matches!(app.jobs[1].state, JobState::Queued));
    assert!(matches!(app.jobs[2].state, JobState::Queued));
    assert!(
        removed
            .iter()
            .all(|id| app.jobs.iter().all(|job| job.id != *id))
    );
    assert_eq!(
        fs::read_to_string(destination.join("FinishedClip.mp4")).unwrap(),
        "published"
    );
    assert_eq!(fs::read_to_string(partial).unwrap(), "partial");
    app.request_close();
    assert_eq!(app.close, CloseState::Confirming);
    app.confirm_close();
    wait(&mut app, |app| app.take_exit());
}

/// Window state in front of the real worker thread and a fake engine script.
fn service_app(tag: &str, download: &str) -> (PathBuf, App<Service>) {
    static ID: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "tdu-ui-{tag}-{}-{}",
        std::process::id(),
        ID.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("out")).unwrap();
    let binary = root.join("engine");
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = --version ]; then printf '0.6.8\n'; exit 0; fi
if [ "$2" = -F ]; then
  printf '%s\n' '│ (index) │ format_id │ resolution │ fps │ source │' '│ 0 │ '\''1080p60'\'' │ '\''1920x1080'\'' │ 60 │ '\''https://example.org/v.m3u8'\'' │'
  exit 0
fi
out=
previous=
for argument in "$@"; do
  if [ "$previous" = -o ]; then out="$argument"; fi
  previous="$argument"
done
{download}
"#
    );
    fs::write(&binary, script).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let mut app = App::new(
        Service::spawn(Engine::new(&binary), || {}),
        EngineSettings::new(binary.display().to_string()),
    );
    app.set_destination(&root.join("out").display().to_string());
    (root, app)
}

fn wait<T: Transport>(app: &mut App<T>, mut done: impl FnMut(&mut App<T>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        app.poll();
        if done(app) {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("the background worker did not answer in time");
}

/// Supplies a fixture-only PATH to child processes without changing the test process.
struct StartupService {
    service: Service,
    path: PathBuf,
}

impl Transport for StartupService {
    fn send(&mut self, mut command: Command) {
        if let Command::Verify { engine, .. } = &mut command {
            *engine = engine.clone().with_env("PATH", self.path.as_os_str());
        }
        self.service.send(command);
    }

    fn drain(&mut self) -> Vec<Event> {
        self.service.drain()
    }
}

const MISE_MISMATCH: &str = "mise ERROR twitch-dlp is not provided by the active node@26.14.0 (set by /example/config.toml)";

fn startup_app(
    root: &std::path::Path,
    settings: EngineSettings,
    default_response: &str,
    installed: &str,
) -> App<StartupService> {
    let script = |name, body: String| {
        let path = root.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    };
    script("twitch-dlp", default_response.to_owned());
    script("ffmpeg", "[ \"$1\" = -version ]".to_owned());
    fs::create_dir(root.join("resolved")).unwrap();
    script(
        "resolved/twitch-dlp",
        format!(
            r#"
if [ "$1" = --version ]; then printf '0.6.8\n'; exit 0; fi
[ "$1" = '{CLIP}' ] || exit 97
if [ "$2" = -F ]; then
  printf '%s\n' '│ (index) │ format_id │ resolution │' '│ 0 │ recovered │ 1080p │'
  exit 0
fi
previous=
for argument in "$@"; do
  if [ "$previous" = -o ]; then printf 'recovered clip' > "$argument"; exit; fi
  previous="$argument"
done
exit 98"#
        ),
    );
    script(
        "mise",
        format!(
            r#"printf '%s\n' "$*" >> '{root}/mise-calls'
[ "$MISE_OFFLINE:$MISE_AUTO_INSTALL:$MISE_EXEC_AUTO_INSTALL" = true:false:false ] || exit 95
case "$*" in
  'ls --installed --no-header node') printf '%s\n' '{installed}';;
  'which --tool=node@26.13.1 twitch-dlp')
    [ -f '{root}/leave-probe-pipe-open' ] || exit 1
    printf '%s\n' '{root}/resolved/twitch-dlp';;
  'which --tool=node@26.13.0 twitch-dlp') printf '%s\n' '{root}/resolved/twitch-dlp';;
  'exec node@26.13.1 -- {root}/resolved/twitch-dlp --version')
    /bin/sleep 10 &
    printf '0.7.0\n';;
  'exec node@26.13.0 -- {root}/resolved/twitch-dlp '*) shift 3; exec "$@";;
  *) exit 96;;
esac"#,
            root = root.display(),
        ),
    );
    let mut app = App::new(
        StartupService {
            service: Service::spawn(Engine::new(root.join("twitch-dlp")), || {}),
            path: root.to_owned(),
        },
        settings,
    );
    app.set_destination(&root.join("out").display().to_string());
    wait(&mut app, |app| {
        !matches!(app.engine, EngineStatus::Verifying)
    });
    app
}

fn mismatch_response() -> String {
    format!(
        "printf '%s\\n' '{MISE_MISMATCH}' 'mise ERROR twitch-dlp is provided by: node@26.13.0, node@26.13.1 node@latest node@99.99.99' >&2; exit 1"
    )
}

#[test]
fn startup_mise_recovery_verifies_pinned_executable_and_uses_it_for_lookup() {
    let harness = Harness::new();
    let mut app = startup_app(
        &harness.root,
        engine_settings_from(Vec::new(), None),
        &mismatch_response(),
        "node  26.13.0\nnode  26.13.1\nnode  26.14.0  /example/config.toml  26.14.0",
    );
    assert_eq!(
        app.engine,
        EngineStatus::Ready {
            version: "0.6.8".to_owned(),
            ffmpeg: true
        }
    );
    app.edit_link(CLIP);
    app.lookup();
    wait(&mut app, |app| !matches!(app.lookup, LookupState::Loading));
    assert_eq!(app.lookup, LookupState::Ready);
    assert_eq!(app.selected_format(), Some("recovered"));
    assert_eq!(app.recovered_node.as_deref(), Some("26.13.0"));
    assert_eq!(app.notice, None);
    let resolved = harness.root.join("resolved/twitch-dlp");
    assert_eq!(
        fs::read_to_string(harness.root.join("mise-calls")).unwrap(),
        format!(
            "ls --installed --no-header node\nwhich --tool=node@26.13.1 twitch-dlp\nwhich --tool=node@26.13.0 twitch-dlp\nexec node@26.13.0 -- {resolved} --version\nexec node@26.13.0 -- {resolved} {CLIP} -F\n",
            resolved = resolved.display(),
        ),
    );
    assert!(app.enqueue());
    wait(&mut app, |app| {
        app.jobs
            .iter()
            .any(|job| matches!(job.state, JobState::Finished { .. }))
    });
    assert_eq!(
        fs::read(harness.root.join("out/ExampleClip.mp4")).unwrap(),
        b"recovered clip"
    );
    let calls = fs::read_to_string(harness.root.join("mise-calls")).unwrap();
    for _ in 0..2 {
        app.verify_engine();
        wait(&mut app, |app| {
            !matches!(app.engine, EngineStatus::Verifying)
        });
        assert_eq!(
            app.engine,
            EngineStatus::Failed(problem(ProblemKind::Engine, MISE_MISMATCH))
        );
        assert_eq!(app.recovered_node, None);
    }
    assert_eq!(
        fs::read_to_string(harness.root.join("mise-calls")).unwrap(),
        calls
    );
}

#[test]
fn startup_mise_recovery_skips_a_candidate_that_leaves_a_probe_pipe_open() {
    let harness = Harness::new();
    fs::write(harness.root.join("leave-probe-pipe-open"), b"").unwrap();
    let app = startup_app(
        &harness.root,
        engine_settings_from(Vec::new(), None),
        &mismatch_response(),
        "node 26.13.0\nnode 26.13.1",
    );
    assert_eq!(
        app.engine,
        EngineStatus::Ready {
            version: "0.6.8".to_owned(),
            ffmpeg: true,
        }
    );
    assert!(app.can_lookup());
    assert_eq!(app.recovered_node.as_deref(), Some("26.13.0"));
    let resolved = harness.root.join("resolved/twitch-dlp");
    assert_eq!(
        fs::read_to_string(harness.root.join("mise-calls")).unwrap(),
        format!(
            "ls --installed --no-header node\nwhich --tool=node@26.13.1 twitch-dlp\nexec node@26.13.1 -- {resolved} --version\nwhich --tool=node@26.13.0 twitch-dlp\nexec node@26.13.0 -- {resolved} --version\n",
            resolved = resolved.display(),
        ),
    );
}

#[test]
fn startup_mise_recovery_preserves_the_vanilla_error_without_a_compatible_provider() {
    let harness = Harness::new();
    let app = startup_app(
        &harness.root,
        engine_settings_from(Vec::new(), None),
        &mismatch_response(),
        "node 26.13.1\nnode 26.14.0",
    );
    assert_eq!(
        app.engine,
        EngineStatus::Failed(problem(ProblemKind::Engine, MISE_MISMATCH))
    );
    assert!(!app.can_lookup());
    assert!(app.recovery_blocked);
    assert_eq!(
        fs::read_to_string(harness.root.join("mise-calls")).unwrap(),
        "ls --installed --no-header node\nwhich --tool=node@26.13.1 twitch-dlp\n"
    );
}

#[test]
fn startup_mise_recovery_keeps_success_silent_and_diagnostics_in_settings() {
    let mut recovered = NativeForm::new();
    recovered.window.controller().transport_mut().events.clear();
    recovered
        .window
        .controller()
        .transport_mut()
        .push(Event::Verified {
            version: Ok("0.6.8".to_owned()),
            vod: Ok(()),
            recovery: Some(Recovery::Recovered {
                engine: Engine::new("/unused/verified-engine"),
                node: "26.13.0".to_owned(),
            }),
        });
    let labels = recovered.labels();
    assert!(labels.iter().any(|text| text == "Twitch link"));
    assert!(
        !labels
            .iter()
            .any(|text| text.contains("26.13.0") || text == "Executable path")
    );
    recovered.click("Settings");
    assert!(
        recovered
            .labels()
            .iter()
            .any(|text| text == "Using Node 26.13.0 for this session.")
    );

    let mut blocked = NativeForm::new();
    blocked.window.controller().transport_mut().events.clear();
    blocked
        .window
        .controller()
        .transport_mut()
        .push(Event::Verified {
            version: Err(problem(ProblemKind::Engine, MISE_MISMATCH)),
            vod: Ok(()),
            recovery: Some(Recovery::Blocked),
        });
    let labels = blocked.labels();
    assert!(
        labels
            .iter()
            .any(|text| text == "No installed Node version could start twitch-dlp.")
    );
    assert!(!labels.iter().any(|text| text.contains("mise ERROR")));
    blocked.click("Open Settings");
    assert!(
        blocked
            .labels()
            .iter()
            .any(|text| text.contains(MISE_MISMATCH))
    );
}

#[test]
fn startup_mise_recovery_leaves_healthy_generic_and_explicit_engines_alone() {
    let vanilla = engine_settings_from(Vec::new(), None);
    let explicit_cli = engine_settings_from(vec!["--engine=twitch-dlp".to_owned()], None);
    let explicit_env = engine_settings_from(Vec::new(), Some("twitch-dlp".to_owned()));
    for (settings, response, expected) in [
        (
            vanilla.clone(),
            "printf '0.7.1\\n'".to_owned(),
            EngineStatus::Ready {
                version: "0.7.1".to_owned(),
                ffmpeg: true,
            },
        ),
        (
            vanilla,
            "printf 'error: FFmpeg is not installed\\n' >&2; exit 1".to_owned(),
            EngineStatus::Failed(problem(
                ProblemKind::Engine,
                "error: FFmpeg is not installed",
            )),
        ),
        (
            explicit_cli,
            mismatch_response(),
            EngineStatus::Failed(problem(ProblemKind::Engine, MISE_MISMATCH)),
        ),
        (
            explicit_env,
            mismatch_response(),
            EngineStatus::Failed(problem(ProblemKind::Engine, MISE_MISMATCH)),
        ),
    ] {
        let harness = Harness::new();
        let app = startup_app(&harness.root, settings, &response, "node 26.13.0");
        assert_eq!(app.engine, expected);
        assert!(!app.recovery_blocked);
        assert!(app.recovered_node.is_none());
        assert!(!harness.root.join("mise-calls").exists());
    }
}

#[test]
fn a_queue_snapshot_cannot_hide_an_unacknowledged_enqueue_on_close() {
    let mut harness = Harness::new();
    harness.ready();
    harness.enqueue_vod();
    let (id, _) = identifiers(&harness.root.join("out"));
    harness.fake_mut().push(Event::Jobs {
        jobs: vec![row(
            id,
            LinkKind::Vod,
            JobState::Cancelled,
            Progress::Indeterminate,
        )],
        active: None,
    });
    harness.app.poll();
    harness.app.clear_terminal_jobs();
    assert!(matches!(
        harness.fake().commands.last(),
        Some(Command::ClearTerminal)
    ));
    harness.fake_mut().push(Event::Jobs {
        jobs: vec![],
        active: None,
    });
    harness.app.poll();
    harness.app.request_close();
    assert_eq!(harness.app.close, CloseState::Confirming);
}

#[test]
fn only_the_verified_settings_are_adopted_or_used_for_lookup() {
    let mut harness = Harness::new();
    let old = PathBuf::from(&harness.app.settings.executable);
    let new = harness.root.join("new-engine");
    for (path, version) in [(&old, "0.6.8"), (&new, "0.7.1")] {
        fs::write(path, format!("#!/bin/sh\nprintf '{version}\\n'\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    harness.app.settings.executable = new.display().to_string();
    harness.ready();
    harness.lookup(VOD);
    for command in &harness.fake().commands {
        if let Command::Adopt { engine } | Command::Lookup { engine, .. } = command {
            assert_eq!(engine.verify().unwrap(), "0.6.8");
        }
    }
}

#[test]
fn adopting_a_verified_engine_keeps_existing_jobs_and_changes_new_jobs() {
    let harness = Harness::new();
    let root = &harness.root;
    let old = root.join("old-engine");
    let new = root.join("new-engine");
    for (path, marker) in [(&old, "old"), (&new, "new")] {
        fs::write(
            path,
            format!("#!/bin/sh\nsleep 0.15\nprintf '{marker}' > \"$5\"\n"),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut service = Service::spawn(Engine::new(old), || {});
    let request = |link| Request::new(Link::parse(link).unwrap(), root.join("out"));
    service.send(Command::Enqueue {
        request: request(CLIP),
    });
    service.send(Command::Adopt {
        engine: Engine::new(new),
    });
    service.send(Command::Enqueue {
        request: request("https://clips.twitch.tv/AnotherClip"),
    });
    let end = Instant::now() + Duration::from_secs(4);
    loop {
        let events = service.drain();
        if events.iter().any(|event| matches!(event, Event::Jobs { jobs, .. } if jobs.len() == 2 && jobs.iter().all(|job| matches!(job.state, JobState::Finished {..})))) {
            break;
        }
        assert!(
            Instant::now() < end,
            "both snapshots must finish without dropping jobs"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fs::read(root.join("out/ExampleClip.mp4")).unwrap(), b"old");
    assert_eq!(fs::read(root.join("out/AnotherClip.mp4")).unwrap(), b"new");
}

#[test]
fn pinned_node_resolves_the_engine_path_before_switching_to_staging() {
    let mut settings = EngineSettings::new("./test-engine");
    settings.node = "26.13.0".to_owned();
    let (program, args) = settings.launch().unwrap();
    assert_eq!(program, "mise");
    assert_eq!(
        args.last().map(PathBuf::from),
        Some(std::env::current_dir().unwrap().join("test-engine"))
    );
}

#[test]
fn worker_reaps_a_cancelled_streamlink_probe_before_starting_a_replacement() {
    let harness = Harness::new();
    let binary = harness.root.join("streamlink");
    let pid_file = harness.root.join("live-probe-pid");
    fs::write(&binary, r#"#!/bin/sh
pid_file="${0%/*}/live-probe-pid"
case "$4" in
    */slow)
        # Let the probe settle into its 10 ms polling loop before announcing startup.
        /bin/sleep 0.012
        printf '%s\n' "$$" > "$pid_file"
        exec /bin/sleep 30
        ;;
    */fresh)
        read -r old_pid < "$pid_file" || exit 2
        if [ -d "/proc/$old_pid" ]; then
            # Test at replacement start; checking after both complete misses the overlap.
            printf '%s\n' 'Available streams: 160p'
        else
            printf '%s\n' 'Available streams: 480p (worst), 720p (best)'
        fi
        ;;
    *) exit 2;;
esac
"#).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let engine = Engine::new("missing-twitch-dlp").with_env("PATH", &harness.root);
    let mut service = Service::spawn(engine.clone(), || {});
    let lookup = |channel, generation| Command::LookupLiveQualities {
        generation,
        link: Link::parse(channel).unwrap(),
        engine: engine.clone(),
    };
    service.send(lookup("https://twitch.tv/slow", 1));
    let deadline = Instant::now() + Duration::from_secs(5);
    let pid = loop {
        if let Ok(value) = fs::read_to_string(&pid_file)
            && let Ok(pid) = value.trim().parse::<u32>()
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "Streamlink probe did not start");
        thread::sleep(Duration::from_millis(1));
    };
    let process = PathBuf::from(format!("/proc/{pid}"));
    assert!(process.exists(), "fixture probe must still be running before cancellation");
    service.send(Command::CancelLiveQualities);
    service.send(lookup("https://twitch.tv/fresh", 2));
    let mut received = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !received || process.exists() {
        for event in service.drain() {
            if let Event::LiveQualities { generation, result } = event {
                assert_eq!(generation, 2);
                assert_eq!(result.unwrap(), ["480p", "720p"], "the old probe was still alive when its replacement started");
                received = true;
            }
        }
        assert!(Instant::now() < deadline, "replacement probe did not finish or old probe survived");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn closed_is_not_reported_while_a_lookup_process_is_alive() {
    let harness = Harness::new();
    let engine = harness.root.join("hanging-engine");
    let pid_file = harness.root.join("lookup-pid");
    fs::write(
        &engine,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 3\n",
            pid_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&engine, fs::Permissions::from_mode(0o700)).unwrap();
    let engine = Engine::new(engine);
    let mut service = Service::spawn(engine.clone(), || {});
    service.send(Command::Lookup {
        generation: 1,
        link: Link::parse(VOD).unwrap(),
        engine,
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let pid = loop {
        if let Ok(pid) = fs::read_to_string(&pid_file)
            && let Ok(pid) = pid.trim().parse::<u32>()
        {
            break pid;
        }
        assert!(Instant::now() < deadline, "lookup did not start");
        thread::sleep(Duration::from_millis(5));
    };
    service.send(Command::Shutdown);
    loop {
        if service.drain().iter().any(|e| matches!(e, Event::Closed)) {
            break;
        }
        assert!(Instant::now() < deadline, "close did not finish");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "lookup process {pid} outlived the window"
    );
}

#[test]
fn native_filename_template_previews_real_metadata_and_submits_the_stem() {
    let mut form = NativeForm::new();
    let generation = form.begin_lookup(VOD);
    form.answer(generation, Ok(formats()));
    form.window.controller().transport_mut().push(Event::Metadata {
        generation,
        metadata: app::controller::Metadata {
            title: Some("Archive: night one".into()), streamer: Some("pixelalba".into()),
            date: Some("2026-12-29".into()), duration: Some(3600),
        },
    });
    form.replace_text("{id}", "{title} - {uploader} [{id}]");
    let labels = form.labels();
    assert!(labels.iter().any(|s| s == "Filename"), "{labels:?}");
    assert!(labels.iter().any(|s| s == "Archive- night one - pixelalba [12345].mp4"), "{labels:?}");
    form.click("Download");
    let requests = form.window.controller().transport().enqueued();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].filename(), Some("Archive- night one - pixelalba [12345]"));
}

#[test]
fn native_missing_metadata_or_bad_number_blocks_template_and_wait_with_reason() {
    let mut form = NativeForm::new();
    let generation = form.begin_lookup(VOD);
    form.answer(generation, Ok(formats()));
    form.replace_text("{id}", "{title} [{id}]");
    let labels = form.labels();
    assert!(labels.iter().any(|s| s.contains("Metadata unavailable for the title placeholder")), "{labels:?}");
    form.click("Download");
    assert!(form.window.controller().transport().enqueued().is_empty());
    form.window.controller().name_template = "{id}".into();
    form.begin_lookup("https://www.twitch.tv/example");
    form.window.controller().live_wait_minutes = "-1".into();
    form.frame(vec![]);
    let labels = form.labels();
    assert!(labels.iter().any(|s| s.contains("Enter wait minutes from 1 to 1440")), "{labels:?}");
    assert!(!form.window.controller().can_enqueue());
}

#[test]
fn native_offline_channel_can_be_queued_to_wait_and_is_labelled_while_retrying() {
    let mut form = NativeForm::new();
    let generation = form.begin_lookup("https://www.twitch.tv/example");
    form.answer(generation, Err(problem(ProblemKind::Unavailable, "Channel offline")));
    form.window.controller().live_wait_minutes = "15".into();
    let labels = form.labels();
    assert!(labels.iter().any(|s| s == "Wait if offline (min)"), "{labels:?}");
    form.click("Download");
    let requests = form.window.controller().transport().enqueued();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].wait_minutes(), Some(15));
    let mut queued = row(identifiers(std::path::Path::new("out")).0, LinkKind::Vod, JobState::Queued, Progress::Indeterminate);
    queued.link = "https://www.twitch.tv/example".into();
    queued.wait_minutes = Some(15);
    queued.retrying = true;
    form.window.controller().transport_mut().push(Event::Jobs { jobs: vec![queued], active: None });
    form.click("Queue (1)");
    let labels = form.labels();
    assert!(labels.iter().any(|s| s == "Waiting for channel"), "{labels:?}");
    assert!(labels.iter().any(|s| s.contains("wait up to 15 min")), "{labels:?}");
}

#[test]
fn native_saved_vod_fragments_offer_resume_not_a_fresh_restart() {
    let mut form = NativeForm::new();
    let staging = identifiers(std::path::Path::new("out"));
    let ready = row(staging.0, LinkKind::Vod, JobState::Failed { problem: problem(ProblemKind::Download, "interrupted") }, Progress::Indeterminate);
    let mut saved: app::storage::Record = (&ready).into();
    saved.state = "Pending".into();
    saved.staging = Some("12345-7".into());
    saved.stem = Some("Archive [12345]".into());
    saved.destination = std::env::temp_dir().to_string_lossy().into_owned();
    form.window.controller().saved.records.push(saved);
    form.click("Queue");
    let labels = form.labels();
    assert!(labels.iter().any(|s| s == "Resume"), "{labels:?}");
    assert!(!labels.iter().any(|s| s == "Restart"), "{labels:?}");
    assert!(labels.iter().any(|s| s.contains("Archive [12345]")), "{labels:?}");
    form.click("Resume");
    assert!(matches!(form.window.controller().transport().commands.last(), Some(Command::ResumeRequest { staging, .. }) if staging == "12345-7"));
}

#[test]
fn native_failed_vod_with_fragments_offers_repair_merge() {
    let mut form = NativeForm::new();
    let id = identifiers(std::path::Path::new("out")).0;
    let mut failed = row(id, LinkKind::Vod, JobState::Failed { problem: problem(ProblemKind::Download, "merge failed") }, Progress::Indeterminate);
    failed.resumable = true;
    failed.can_retry = true;
    form.window.controller().transport_mut().push(Event::Jobs { jobs: vec![failed], active: None });
    form.click("Queue (1)");
    assert!(form.labels().iter().any(|s| s == "Repair download"));
    form.click("Repair download");
    assert!(matches!(form.window.controller().transport().commands.last(), Some(Command::Repair(got)) if *got == id));
    assert!(matches!(form.window.controller().jobs[0].state, JobState::Queued));
}

#[test]
fn native_settings_exposes_chromium_dependencies_and_validates_port() {
    let mut form = NativeForm::new();
    form.click("Settings");
    let labels = form.labels();
    assert!(labels.iter().any(|s| s == "Chromium fallback"), "{labels:?}");
    form.frame_at(0.8, vec![
        egui::Event::PointerMoved(egui::pos2(640.0, 480.0)),
        egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -120.0), modifiers: egui::Modifiers::NONE },
    ]);
    for step in 1..=8 { form.frame_at(0.8 + f64::from(step) / 60.0, vec![]); }
    let labels: Vec<String> = form.frame_at(0.96, vec![]).into_iter().map(|(s, _)| s).collect();
    for label in ["Run Chromium headless", "Chromium executable (optional)", "Launch timeout (seconds)"] {
        assert!(labels.iter().any(|s| s == label), "missing {label}: {labels:?}");
    }
    form.frame_at(1.0, vec![
        egui::Event::PointerMoved(egui::pos2(640.0, 480.0)),
        egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -120.0), modifiers: egui::Modifiers::NONE },
    ]);
    for step in 1..=8 { form.frame_at(1.0 + f64::from(step) / 60.0, vec![]); }
    let labels: Vec<String> = form.frame_at(1.16, vec![]).into_iter().map(|(s, _)| s).collect();
    for label in ["DevTools port", "Dependencies", "9222"] {
        assert!(labels.iter().any(|s| s == label), "missing {label}: {labels:?}");
    }
    form.window.controller().settings.browser.port = "80".into();
    let labels: Vec<String> = form.frame_at(1.17, vec![]).into_iter().map(|(s, _)| s).collect();
    assert!(labels.iter().any(|s| s.contains("CDP port must be between 1024 and 65535")), "{labels:?}");
    form.frame_at(1.2, vec![egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -500.0), modifiers: egui::Modifiers::NONE }]);
    for step in 1..=8 { form.frame_at(1.2 + f64::from(step) / 60.0, vec![]); }
    let labels: Vec<String> = form.frame_at(1.35, vec![]).into_iter().map(|(s, _)| s).collect();
    for label in ["npm", "aria2c", "Chromium", "Verify engine", "Done"] {
        assert!(labels.iter().any(|s| s == label), "missing {label}: {labels:?}");
    }
}
