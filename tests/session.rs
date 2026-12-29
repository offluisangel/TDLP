#![allow(dead_code)]
#[path = "../src/app/mod.rs"]
mod app;
use app::{
    controller::{App, Transport},
    service::{Command, Event, JobView},
    settings::EngineSettings,
};
use twitch_dlp_ui::{Engine, JobState, Link, Queue, Request, Section};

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
