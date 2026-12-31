#![cfg(unix)]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};
use twitch_dlp_ui::{Engine, JobId, JobState, Link, Queue, Request};
const V: &str = "https://www.twitch.tv/videos/12345";
const C: &str = "https://clips.twitch.tv/TestSlug";
struct F(PathBuf);
impl F {
    fn new(n: &str) -> Self {
        let p = std::env::temp_dir().join(format!("t2-{}-{n}", std::process::id()));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn engine(&self, body: &str) -> Engine {
        let p = self.0.join("engine");
        fs::write(
            &p,
            format!(
                "#!/bin/sh\nr='{}'\nprintf '%s\\n' \"$@\" >> \"$r/argv\"\no=$5\n{body}\n",
                self.0.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
        Engine::new(p)
    }
    fn req(&self, u: &str) -> Request {
        Request::new(Link::parse(u).unwrap(), &self.0)
    }
    fn read(&self, n: &str) -> String {
        fs::read_to_string(self.0.join(n)).unwrap()
    }
}
impl Drop for F {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn wait<T>(mut p: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(4);
    loop {
        if let Some(v) = p() {
            return v;
        }
        assert!(Instant::now() < end, "condition timed out");
        thread::sleep(Duration::from_millis(5))
    }
}
fn done(q: &mut Queue, id: JobId) -> JobState {
    wait(|| {
        q.tick();
        let s = q.job(id)?.state();
        s.is_terminal().then(|| s.clone())
    })
}
fn live(p: &str) -> bool {
    fs::read_to_string(format!("/proc/{p}/stat")).is_ok_and(|s| {
        s.rsplit_once(") ")
            .is_some_and(|(_, r)| !r.starts_with('Z') && !r.starts_with('X'))
    })
}
#[test]
fn cancel_after_prompt_leader_exit() {
    let f = F::new("prompt");
    let mut q = Queue::new(f.engine(
        r#"
(trap '' TERM; exec /bin/sleep 3) &
printf '%s %s\n' "$$" "$!" > "$r/pids"
exit 0
"#,
    ));
    let id = q.enqueue(f.req(V)).unwrap();
    q.tick();
    let (_leader, b) = wait(|| {
        let p = fs::read_to_string(f.0.join("pids")).ok()?;
        let (a, b) = p.trim().split_once(' ')?;
        (!live(a) && live(b)).then(|| (a.to_owned(), b.to_owned()))
    });
    q.tick();
    assert!(matches!(q.job(id).unwrap().state(), JobState::Running));
    assert!(q.cancel(id));
    let state = done(&mut q, id);
    assert!(
        !live(&b),
        "helper {b} survived a successful cancel; job is {state:?}"
    );
    assert!(matches!(state, JobState::Cancelled));
}
#[test]
fn failed_merge_cannot_publish_incomplete_mp4() {
    let f = F::new("merge");
    let mut q = Queue::new(f.engine(
        r#"
printf broken > "$o"
printf chunk > "$o.part-Frag1"
printf 'WARN: Keeping fragments because merging failed with code 1\n' >&2
exit 0
"#,
    ));
    let id = q.enqueue(f.req(V)).unwrap();
    let s = done(&mut q, id);
    assert!(
        matches!(s, JobState::Failed { .. }),
        "merge failure settled as {s:?}"
    );
    assert!(!f.0.join("12345.mp4").exists());
    assert!(q.job(id).unwrap().resumable());
}
#[test]
fn cancelled_clip_retry_cannot_publish_old_output() {
    let f = F::new("clip-retry");
    let mut q = Queue::new(f.engine(
        r#"
if [ -e "$o" ]; then printf '[download] File already exists, skipping\n' >&2; exit 0; fi
if [ ! -e "$r/attempted" ]; then touch "$r/attempted"; printf bad > "$o"; /bin/sleep 3; exit 0; fi
printf good > "$o"
"#,
    ));
    let id = q.enqueue(f.req(C)).unwrap();
    wait(|| {
        q.tick();
        q.job(id)
            .and_then(|j| j.staging())
            .filter(|p| fs::read(p.join("download.mp4")).is_ok_and(|b| b == b"bad"))
            .map(|_| ())
    });
    assert!(q.cancel(id));
    assert!(matches!(done(&mut q, id), JobState::Cancelled));
    assert!(!q.job(id).unwrap().resumable());
    assert!(q.retry(id));
    assert!(matches!(done(&mut q, id), JobState::Finished { .. }));
    assert_eq!(f.read("TestSlug.mp4"), "good");
}
#[test]
fn retry_does_not_jump_pending_job() {
    let f = F::new("order");
    let mut q = Queue::new(f.engine(
        r#"
if [ ! -e "$r/attempted" ]; then touch "$r/attempted"; exit 1; fi
printf ok > "$o"
"#,
    ));
    let id = q.enqueue(f.req(C)).unwrap();
    assert!(matches!(done(&mut q, id), JobState::Failed { .. }));
    assert!(f.read("argv").lines().any(|arg| arg == C));
    let c2 = "https://clips.twitch.tv/SecondClip";
    q.enqueue(f.req(c2)).unwrap();
    assert!(q.retry(id));
    assert!(matches!(done(&mut q, id), JobState::Finished { .. }));
    assert_eq!(
        f.read("argv")
            .lines()
            .filter(|l| l.starts_with("https:"))
            .collect::<Vec<_>>(),
        [C, c2, C]
    );
}
