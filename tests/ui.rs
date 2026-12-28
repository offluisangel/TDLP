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

use app::controller::{App, CloseState, EngineStatus, Extent, LookupState, Transport};
use app::service::{Command, Event, JobView, Service};
use app::settings::{EngineSettings, engine_path_from};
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
                Command::Enqueue { request } => Some(request),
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
        });
        self.app.poll();
        assert!(matches!(self.app.engine, EngineStatus::Ready { .. }));
    }

    fn ready_without_ffmpeg(&mut self) {
        self.fake_mut().push(Event::Verified {
            version: Ok("0.6.8".to_owned()),
            vod: Err(problem(ProblemKind::Engine, "FFmpeg is required")),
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
            .is_some_and(|detail| detail.contains("después"))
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
        link: VOD.to_owned(),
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

    assert_eq!(engine_path_from(Vec::new(), None), "twitch-dlp");
    assert_eq!(
        engine_path_from(Vec::new(), Some("/opt/engine".to_owned())),
        "/opt/engine"
    );
    assert_eq!(
        engine_path_from(
            vec!["--engine".to_owned(), "/cli/engine".to_owned()],
            Some("/opt/engine".to_owned())
        ),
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

fn wait(app: &mut App<Service>, mut done: impl FnMut(&mut App<Service>) -> bool) {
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

#[test]
fn a_queue_snapshot_cannot_hide_an_unacknowledged_enqueue_on_close() {
    let mut harness = Harness::new();
    harness.ready();
    harness.enqueue_vod();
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
