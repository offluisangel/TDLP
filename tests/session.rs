#![allow(dead_code)]
#[path = "../src/app/mod.rs"]
mod app;
use app::{
    controller::{App, Transport},
    service::{Command, Event, JobView},
    settings::EngineSettings,
};
use twitch_dlp_ui::{
    AudioPolicy, Downloader, Engine, JobState, Link, Problem, ProblemKind, Queue, Request, Section,
};

#[derive(Default)]
struct Fake(Vec<Command>, Vec<Event>);
impl Transport for Fake {
    fn send(&mut self, c: Command) {
        self.0.push(c);
    }
    fn drain(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.1)
    }
}
#[test]
fn restart_restores_preferences_and_offers_pending_work_without_running_it() {
    let dir = std::env::temp_dir().join(format!("tdlp-restore-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut q = Queue::new(Engine::new("unused"));
    let id = q
        .enqueue(
            Request::new(
                Link::parse("https://www.twitch.tv/videos/12345").unwrap(),
                &dir,
            )
            .with_section(Section::from_minutes("5", 10).unwrap())
            .with_format(Some("720p".into()))
            .with_rate_limit(Some(512)),
        )
        .unwrap();
    let mut job = JobView::of(q.job(id).unwrap());
    let mut first =
        App::new(Fake::default(), EngineSettings::new("unused")).with_session(Some(dir.clone()));
    first.set_destination(dir.to_str().unwrap());
    first.transport_mut().1.push(Event::Jobs {
        jobs: vec![job.clone()],
        active: None,
    });
    first.poll();
    first.request_close();
    let mut second =
        App::new(Fake::default(), EngineSettings::new("other")).with_session(Some(dir.clone()));
    assert_eq!(second.destination, dir.to_str().unwrap());
    assert_eq!(second.settings.executable, "other");
    assert_eq!(second.saved.records.len(), 1);
    assert!(
        !second
            .transport()
            .0
            .iter()
            .any(|c| matches!(c, Command::Enqueue { .. }))
    );
    second.transport_mut().1.push(Event::Verified {
        version: Ok("1".into()),
        vod: Ok(()),
        recovery: None,
    });
    second.poll();
    second.restore_job(0);
    let Some(Command::Enqueue { request }) = second.transport().0.last() else {
        panic!("missing restored job")
    };
    assert_eq!(request.destination(), dir);
    assert_eq!(request.format(), Some("720p"));
    assert_eq!(request.rate_limit(), Some(512));
    assert_eq!(request.section().unwrap().start_seconds(), 300);
    assert_eq!(request.section().unwrap().end_seconds(), 900);
    job.state = JobState::Finished {
        file: dir.join("video.mp4"),
    };
    second.transport_mut().1.extend([
        Event::Jobs {
            jobs: vec![job],
            active: None,
        },
        Event::Enqueued,
    ]);
    second.poll();
    let third =
        App::new(Fake::default(), EngineSettings::new("other")).with_session(Some(dir.clone()));
    assert_eq!(third.saved.records.len(), 1);
    assert_eq!(
        third.saved.records[0].file.as_deref(),
        dir.join("video.mp4").to_str()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn clear_history_survives_snapshots_and_restart_without_touching_downloads() {
    let dir = std::env::temp_dir().join(format!("tdlp-history-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let launch =
        || App::new(Fake::default(), EngineSettings::new("unused")).with_session(Some(dir.clone()));
    let video = dir.join("video.mp4");
    std::fs::write(&video, b"video").unwrap();
    let mut queue = Queue::new(Engine::new("unused"));
    let mut job = |number| {
        let link = Link::parse(&format!("https://www.twitch.tv/videos/{number}")).unwrap();
        let id = queue.enqueue(Request::new(link, &dir)).unwrap();
        JobView::of(queue.job(id).unwrap())
    };
    let mut done = job(12345);
    done.state = JobState::Finished { file: video.clone() };
    let pending = job(23456);
    let active = job(34567);
    let mut app = launch();
    app.set_destination(dir.to_str().unwrap());
    app.saved.quality = "720p".into();
    app.saved.records = vec![(&done).into(), (&pending).into()];
    app.transport_mut().1.push(Event::Verified {
        version: Ok("1".into()),
        vod: Ok(()),
        recovery: None,
    });
    app.poll();
    app.restore_job(1);
    app.clear_history();
    assert_eq!(app.saved.records.len(), 2);
    let snapshot = || Event::Jobs {
        jobs: vec![done.clone(), active.clone()],
        active: Some(active.id),
    };
    app.transport_mut().1.extend([snapshot(), Event::Enqueued]);
    app.poll();
    let original = launch().saved;
    assert_eq!(original.records.len(), 3);
    let commands = app.transport().0.len();
    app.saved.quality.push('\0');
    app.clear_history();
    assert!(app.notice.as_deref().unwrap().contains("Could not save"));
    assert_eq!(app.saved.records.len(), 2);
    assert_eq!(launch().saved, original);
    app.saved.quality.pop();
    app.clear_history();
    let mut expected = original;
    expected.records.retain(|r| r.state != "Finished");
    assert_eq!(launch().saved, expected);
    app.transport_mut().1.push(snapshot());
    app.poll();
    assert!(app.saved.records.is_empty());
    assert_eq!(app.active, Some(active.id));
    assert_eq!(app.jobs.len(), 2);
    assert_eq!(app.transport().0.len(), commands);
    assert_eq!(launch().saved, expected);
    assert_eq!(std::fs::read(video).unwrap(), b"video");
    std::fs::remove_dir_all(dir).unwrap();
}

fn restart_with(request: Request, ffmpeg: bool) -> App<Fake> {
    let dir = std::env::temp_dir().join(format!("tdlp-options-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut queue = Queue::new(Engine::new("unused"));
    let id = queue.enqueue(request).unwrap();
    let job = JobView::of(queue.job(id).unwrap());
    let mut first =
        App::new(Fake::default(), EngineSettings::new("unused")).with_session(Some(dir.clone()));
    first.transport_mut().1.push(Event::Jobs {
        jobs: vec![job],
        active: None,
    });
    first.poll();
    let mut restored =
        App::new(Fake::default(), EngineSettings::new("unused")).with_session(Some(dir.clone()));
    restored.transport_mut().1.push(Event::Verified {
        version: Ok("1".into()),
        vod: if ffmpeg {
            Ok(())
        } else {
            Err(Problem {
                kind: ProblemKind::Engine,
                detail: "No FFmpeg".into(),
            })
        },
        recovery: None,
    });
    restored.poll();
    std::fs::remove_dir_all(dir).unwrap();
    restored
}

#[test]
fn restores_direct_channel_recording_without_ffmpeg() {
    let link = Link::parse("https://www.twitch.tv/example").unwrap();
    let request = Request::new(link, std::env::temp_dir().join("tdlp-pending"))
        .with_live_from_now(17)
        .with_format(Some("720p".into()));
    let mut app = restart_with(request, false);
    app.restore_job(0);
    let Some(Command::Enqueue { request }) = app.transport().0.last() else {
        panic!("missing direct recording: {:?}", app.notice)
    };
    assert_eq!(request.live_from_now(), Some(17));
    assert_eq!(request.format(), Some("720p"));
    assert_eq!(request.downloader(), Downloader::Fetch);
    assert_eq!(request.audio_policy(), AudioPolicy::Auto);
    assert!(!request.keep_fragments());
    assert_eq!(request.rate_limit(), None);
    assert!(request.section().is_none());
}

#[test]
fn restores_advanced_vod_options_with_range_and_rate() {
    let link = Link::parse("https://www.twitch.tv/videos/12345").unwrap();
    let request = Request::new(link, std::env::temp_dir().join("tdlp-pending"))
        .with_downloader(Downloader::Aria2c)
        .with_audio_policy(AudioPolicy::SameFormat)
        .with_keep_fragments(true)
        .with_rate_limit(Some(256))
        .with_section(Section::from_minutes("5", 10).unwrap());
    let mut app = restart_with(request, true);
    app.restore_job(0);
    let Some(Command::Enqueue { request }) = app.transport().0.last() else {
        panic!("missing VOD: {:?}", app.notice)
    };
    assert_eq!(request.live_from_now(), None);
    assert_eq!(request.downloader(), Downloader::Aria2c);
    assert_eq!(request.audio_policy(), AudioPolicy::SameFormat);
    assert!(request.keep_fragments());
    assert_eq!(request.rate_limit(), Some(256));
    assert_eq!(request.section().unwrap().start_seconds(), 300);
    assert_eq!(request.section().unwrap().end_seconds(), 900);
}

#[test]
fn invalid_saved_modes_never_enqueue_or_consume_the_record() {
    let link = Link::parse("https://www.twitch.tv/example").unwrap();
    let mut app = restart_with(Request::new(link, std::env::temp_dir().join("tdlp-pending")), false);
    let original = app.saved.records[0].clone();
    let before = app.transport().0.len();
    app.restore_job(0);
    assert_eq!(app.notice.as_deref(), Some("FFmpeg is required for VODs."));
    assert_eq!(app.transport().0.len(), before);
    for case in 0..10 {
        let mut record = original.clone();
        record.live_minutes = Some(10);
        match case {
            0 => record.live_minutes = Some(0),
            1 => record.live_minutes = Some(u32::MAX),
            2 => record.link = "https://www.twitch.tv/videos/12345".into(),
            3 => record.rate = Some(256),
            4 => record.downloader = "curl".into(),
            5 => record.audio_policy = "quality".into(),
            6 => record.keep_fragments = true,
            7 => {
                record.start = Some("00:01:00".into());
                record.end = Some("00:02:00".into());
            }
            _ => {
                record.link = "https://clips.twitch.tv/Foo".into();
                record.live_minutes = None;
                if case == 8 {
                    record.keep_fragments = true;
                } else {
                    record.audio_policy = "off".into();
                }
            }
        }
        app.saved.records[0] = record.clone();
        app.notice = None;
        app.restore_job(0);
        assert_eq!(
            app.notice.as_deref(),
            Some("Invalid saved download."),
            "{case}"
        );
        assert_eq!(app.transport().0.len(), before);
        assert_eq!(app.saved.records, [record]);
    }
}

#[test]
fn close_before_ack_preserves_the_accepted_job_once() {
    let dir = std::env::temp_dir().join(format!("tdlp-close-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let launch =
        || App::new(Fake::default(), EngineSettings::new("unused")).with_session(Some(dir.clone()));
    let mut app = launch();
    app.transport_mut().1.push(Event::Verified {
        version: Ok("1".into()),
        vod: Ok(()),
        recovery: None,
    });
    app.poll();
    app.set_destination(dir.to_str().unwrap());
    app.edit_link("https://www.twitch.tv/videos/12345");
    app.lookup();
    let Some(Command::Lookup { generation, .. }) = app.transport().0.last() else {
        panic!()
    };
    let generation = *generation;
    app.transport_mut().1.push(Event::Formats {
        generation,
        result: Ok(vec![twitch_dlp_ui::Format {
            id: "720p".into(),
            resolution: None,
            fps: None,
        }]),
    });
    app.poll();
    assert!(app.enqueue());
    app.request_close();
    app.confirm_close();
    let mut q = Queue::new(Engine::new("unused"));
    let id = q
        .enqueue(
            Request::new(
                Link::parse("https://www.twitch.tv/videos/12345").unwrap(),
                &dir,
            )
            .with_format(Some("720p".into())),
        )
        .unwrap();
    app.transport_mut().1.extend([
        Event::Jobs {
            jobs: vec![JobView::of(q.job(id).unwrap())],
            active: None,
        },
        Event::Enqueued,
        Event::Jobs {
            jobs: vec![],
            active: None,
        },
        Event::Closed,
    ]);
    app.poll();
    assert!(app.take_exit());
    let reopened = launch();
    assert_eq!(reopened.saved.records.len(), 1);
    assert_eq!(reopened.saved.records[0].format, "720p");
    assert_eq!(reopened.saved.records[0].state, "Pending");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn typed_trim_cannot_submit_a_range_outside_the_timeline() {
    use app::controller::{Extent, Metadata};
    let mut app = App::new(Fake::default(), EngineSettings::new("fixture"));
    app.transport_mut().1.push(Event::Verified {
        version: Ok("1".into()),
        vod: Ok(()),
        recovery: None,
    });
    app.poll();
    app.edit_link("https://www.twitch.tv/videos/12345");
    app.lookup();
    let Some(Command::Lookup { generation, .. }) = app.transport().0.last() else {
        panic!()
    };
    let generation = *generation;
    app.transport_mut().1.extend([
        Event::Formats {
            generation,
            result: Ok(vec![twitch_dlp_ui::Format {
                id: "720p".into(),
                resolution: None,
                fps: None,
            }]),
        },
        Event::Metadata {
            generation,
            metadata: Metadata {
                duration: Some(60),
                ..Default::default()
            },
        },
    ]);
    app.poll();
    app.set_extent(Extent::Range);
    app.set_range("01:30", "02:00");
    let before = app.transport().0.len();
    assert!(!app.enqueue());
    assert_eq!(
        app.section_problem.as_deref(),
        Some("Choose a range within the video duration.")
    );
    assert_eq!(app.transport().0.len(), before);
    assert!(!app.needs_confirmation());
    app.set_range("00:59", "01:00");
    assert!(app.enqueue());
    let Some(Command::Enqueue { request }) = app.transport().0.last() else {
        panic!()
    };
    let section = request.section().unwrap();
    assert_eq!((section.start_seconds(), section.end_seconds()), (59, 60));
}

#[test]
fn pending_static_vod_adopts_its_saved_staging_but_live_and_clip_do_not() {
    let dir = std::env::temp_dir().join(format!("tdlp-resume-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (url, staging, resumes) in [
        ("https://www.twitch.tv/videos/12345", Some("12345-1"), true),
        ("https://www.twitch.tv/example", Some("example-1"), false),
        ("https://clips.twitch.tv/ExampleClip", Some("ExampleClip-1"), false),
        ("https://www.twitch.tv/videos/12345", None, false),
    ] {
        let mut app = App::new(Fake::default(), EngineSettings::new("unused")).with_session(Some(dir.clone()));
        app.transport_mut().1.push(Event::Verified { version: Ok("1".into()), vod: Ok(()), recovery: None });
        app.poll();
        app.saved.records = vec![app::storage::Record {
            link: url.into(), destination: dir.to_string_lossy().into(), state: "Pending".into(),
            staging: staging.map(str::to_owned), ..Default::default()
        }];
        app.restore_job(0);
        assert_eq!(app.saved.records[0].can_resume(), resumes, "{url} {staging:?}");
        let last = app.transport().0.last().unwrap();
        if resumes {
            assert!(matches!(last, Command::ResumeRequest { staging: name, .. } if name == "12345-1"));
        } else {
            assert!(matches!(last, Command::Enqueue { .. }));
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn browser_preferences_round_trip_and_apply_only_when_verification_is_requested() {
    let dir = std::env::temp_dir().join(format!("tdlp-browser-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let saved = app::storage::Session {
        browser_headless: true,
        browser_executable: "/opt/chromium".into(),
        browser_timeout: 24,
        browser_port: 9333,
        ..Default::default()
    };
    app::storage::save(&dir, &saved).unwrap();
    let mut app = App::new(Fake::default(), EngineSettings::new("unused")).with_session(Some(dir.clone()));
    assert!(app.settings.browser.headless);
    assert_eq!(app.settings.browser.executable, "/opt/chromium");
    assert_eq!(app.settings.browser.timeout(), Some(24));
    assert_eq!(app.settings.browser.port_number(), Some(9333));
    app.transport_mut().1.push(Event::Verified { version: Ok("1".into()), vod: Ok(()), recovery: None });
    app.poll();
    let before = app.transport().0.len();
    app.verify_engine();
    assert_eq!(app.transport().0.len(), before + 1);
    app.request_close();
    assert_eq!(app::storage::load(&dir).unwrap().browser_port, 9333);
    std::fs::remove_dir_all(dir).unwrap();
}
