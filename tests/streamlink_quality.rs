#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
use twitch_dlp_ui::{Engine, Link, ProblemKind, streamlink_qualities};

struct Fixture(PathBuf);

impl Fixture {
    fn new(script: &str) -> Self {
        static ID: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "tdu-streamlink-{}-{}", std::process::id(), ID.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&root).unwrap();
        let path = root.join("streamlink");
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        Self(root)
    }

    fn engine(&self) -> Engine {
        Engine::new("must-not-launch-node").with_prefix(["unexpected-prefix".into()])
            .with_env("PATH", &self.0)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn lists_named_video_qualities_via_system_streamlink_and_excludes_aliases() {
    let fixture = Fixture::new(r#"
[ "$#" = 4 ] && [ "$1" = '--no-config' ] && [ "$2" = '--loglevel' ] &&
  [ "$3" = 'none' ] && [ "$4" = 'https://www.twitch.tv/example' ] || exit 3
printf '%s\n' 'Available streams: audio_only (worst), 480p (480p30, worst-unfiltered), 720p60_portrait, 720p60_alt2, 720p60 (best, best-unfiltered), best, source, 480p, captions'
"#);
    let channel = Link::parse("https://m.twitch.tv/Example/?tracking=private").unwrap();
    let stop = AtomicBool::new(false);
    assert_eq!(streamlink_qualities(&fixture.engine(), &channel, &stop).unwrap(),
        ["480p", "720p60_portrait", "720p60_alt2", "720p60"]);
}

#[test]
fn listing_errors_do_not_surface_output_or_signed_addresses() {
    let fixture = Fixture::new(r#"
printf '%s\n' '{"error":"https://example.invalid/live?sig=never-show"}' >&2
printf '%s\n' 'Available streams: 720p'
exit 1
"#);
    let channel = Link::parse("https://twitch.tv/example").unwrap();
    let problem = streamlink_qualities(&fixture.engine(), &channel, &AtomicBool::new(false)).unwrap_err();
    assert_eq!(problem.kind, ProblemKind::Listing);
    assert_eq!(problem.detail, "Streamlink could not list qualities for this channel.");
}

#[test]
fn cancelling_a_running_quality_probe_does_not_wait_for_the_process() {
    let fixture = Fixture::new(r#"
printf '%s\n' "$$" > "${0%/*}/started"
exec /bin/sleep 30
"#);
    let channel = Link::parse("https://twitch.tv/example").unwrap();
    let engine = fixture.engine();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let probe = scope.spawn(|| streamlink_qualities(&engine, &channel, &stop));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !fixture.0.join("started").is_file() {
            assert!(Instant::now() < deadline, "Streamlink fixture did not start");
            thread::sleep(Duration::from_millis(10));
        }
        let now = Instant::now();
        stop.store(true, Ordering::Release);
        let problem = probe.join().unwrap().unwrap_err();
        assert_eq!(problem.detail, "Streamlink quality lookup was cancelled.");
        assert!(now.elapsed() < Duration::from_secs(5));
    });
}
