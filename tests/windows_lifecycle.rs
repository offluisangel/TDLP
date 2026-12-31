#![cfg(windows)]

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use twitch_dlp_ui::{Engine, JobState, Link, Queue, Request};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "tdlp-windows-lifecycle-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).expect("create isolated fixture directory");
        Self(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn engine(&self) -> Engine {
        let parent = self.path("parent.ps1");
        let child = self.path("child.ps1");
        let parent_pulse = self.path("parent.pulse");
        let child_pulse = self.path("child.pulse");
        fs::write(&child, format!(
            "$n=0; while ($true) {{ $n++; Set-Content -LiteralPath '{}' -Value $n; Start-Sleep -Milliseconds 80 }}\n",
            ps_quote(&child_pulse)
        )).expect("write child fixture");
        fs::write(&parent, format!(
            "$p=Start-Process -FilePath 'powershell.exe' -PassThru -ArgumentList @('-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-File','\"{}\"'); Set-Content -LiteralPath '{}' -Value $p.Id; $n=0; while ($true) {{ $n++; Set-Content -LiteralPath '{}' -Value $n; Start-Sleep -Milliseconds 80 }}\n",
            ps_quote(&child), ps_quote(&self.path("child.pid")), ps_quote(&parent_pulse)
        )).expect("write parent fixture");
        Engine::new("powershell.exe").with_prefix([
            OsString::from("-NoProfile"),
            OsString::from("-NonInteractive"),
            OsString::from("-ExecutionPolicy"),
            OsString::from("Bypass"),
            OsString::from("-File"),
            parent.into_os_string(),
        ])
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ps_quote(path: &Path) -> String {
    path.to_string_lossy().replace('\'', "''")
}

fn wait_for(label: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        thread::sleep(Duration::from_millis(25));
    }
}

fn pulse(path: &Path) -> u64 {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

#[test]
fn queue_pause_resumes_owned_parent_and_child_and_cancel_cleans_tree() {
    let fixture = Fixture::new();
    let engine = fixture.engine();
    let link = Link::parse("https://clips.twitch.tv/OneClip").unwrap();
    let destination = fixture.path("out");
    fs::create_dir_all(&destination).unwrap();
    let mut queue = Queue::new(engine);
    let id = queue.enqueue(Request::new(link, destination)).unwrap();
    queue.tick();
    assert!(
        matches!(queue.job(id).unwrap().state(), JobState::Running),
        "unexpected initial state: {:?}",
        queue.job(id).unwrap().state()
    );

    let parent_pulse = fixture.path("parent.pulse");
    let child_pulse = fixture.path("child.pulse");
    wait_for("both native fixture processes to start", || {
        pulse(&parent_pulse) > 0 && pulse(&child_pulse) > 0
    });
    assert!(queue.pause(id));
    assert!(matches!(queue.job(id).unwrap().state(), JobState::Paused));
    let parent_at_pause = pulse(&parent_pulse);
    let child_at_pause = pulse(&child_pulse);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(
        pulse(&parent_pulse),
        parent_at_pause,
        "parent continued while paused"
    );
    assert_eq!(
        pulse(&child_pulse),
        child_at_pause,
        "descendant continued while paused"
    );

    assert!(queue.resume(id));
    assert!(matches!(queue.job(id).unwrap().state(), JobState::Running));
    wait_for("both fixture processes to resume", || {
        pulse(&parent_pulse) > parent_at_pause && pulse(&child_pulse) > child_at_pause
    });
    assert!(queue.cancel(id));
    wait_for("queue cancellation", || {
        queue.tick();
        matches!(queue.job(id).unwrap().state(), JobState::Cancelled)
    });
    assert_tree_stopped(&parent_pulse, &child_pulse);
}

#[test]
fn probe_cancellation_returns_an_error_and_stops_the_started_descendant() {
    let fixture = Fixture::new();
    let engine = fixture.engine();
    let parent_pulse = fixture.path("parent.pulse");
    let child_pulse = fixture.path("child.pulse");
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let readiness = scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if pulse(&parent_pulse) > 0 && pulse(&child_pulse) > 0 {
                    stop.store(true, Ordering::Release);
                    return true;
                }
                thread::sleep(Duration::from_millis(25));
            }
            stop.store(true, Ordering::Release);
            false
        });
        let result = engine.verify_until_cancelled(&stop);
        assert!(
            readiness.join().unwrap(),
            "the probe fixture did not start both processes"
        );
        let problem = result.unwrap_err();
        assert!(
            problem.detail.contains("The engine check was cancelled."),
            "{problem:?}"
        );
    });
    assert_tree_stopped(&parent_pulse, &child_pulse);
}

fn assert_tree_stopped(parent_pulse: &Path, child_pulse: &Path) {
    thread::sleep(Duration::from_millis(150));
    let parent_after_cancel = pulse(parent_pulse);
    let child_after_cancel = pulse(child_pulse);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        pulse(parent_pulse),
        parent_after_cancel,
        "parent survived cancellation"
    );
    assert_eq!(
        pulse(child_pulse),
        child_after_cancel,
        "descendant survived cancellation"
    );
}
