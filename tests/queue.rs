use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
use twitch_dlp_ui::{Engine, JobId, JobState, Link, ProblemKind, Queue, Request, Section};

const VOD: &str = "https://www.twitch.tv/videos/12345";
const FIRST_CLIP: &str = "https://clips.twitch.tv/OneClip";
const SECOND_CLIP: &str = "https://clips.twitch.tv/TwoClip";

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        static ID: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "tdu-queue-{tag}-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("out")).unwrap();
        Self { root }
    }

    fn destination(&self) -> PathBuf {
        self.root.join("out")
    }

    fn staging(&self, name: &str) -> PathBuf {
        self.destination().join(".twitch-dlp-ui").join(name)
    }

    fn engine(&self, body: &str) -> Engine {
        let preamble = format!(
            r#"LOG='{root}/args.log'
DIR='{root}'
out=
previous=
for argument in "$@"; do
  if [ "$previous" = -o ]; then out="$argument"; fi
  previous="$argument"
done
printf '%s\n' '---' >> "$LOG"
printf '%s\n' "$@" >> "$LOG"
count=0
if [ -f "$DIR/count" ]; then count=$(cat "$DIR/count"); fi
count=$((count + 1))
printf '%s\n' "$count" > "$DIR/count""#,
            root = self.root.display()
        );
        self.write_engine(&format!("{preamble}\n{body}\n"))
    }

    fn write_engine(&self, script: &str) -> Engine {
        let binary = self.root.join("engine");
        fs::write(&binary, format!("#!/bin/sh\n{script}")).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        Engine::new(binary)
    }

    fn attempts(&self) -> Vec<Vec<String>> {
        let log = fs::read_to_string(self.root.join("args.log")).unwrap_or_default();
        log.split("---\n")
            .filter(|block| !block.trim().is_empty())
            .map(|block| block.lines().map(str::to_owned).collect())
            .collect()
    }

    fn order(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("order.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn published(&self) -> Vec<PathBuf> {
        let mut files: Vec<_> = fs::read_dir(self.destination())
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .collect();
        files.sort();
        files
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn run_until_done(queue: &mut Queue, id: JobId) -> JobState {
    wait_for("the download to settle", || {
        queue.tick();
        let state = queue.job(id)?.state().clone();
        state.is_terminal().then_some(state)
    })
}

#[test]
fn downloads_run_one_after_another_without_overlap() {
    let fixture = Fixture::new("serial");
    let engine = fixture.engine(
        r#"printf 'start %s\n' "$out" >> "$DIR/order.log"
sleep 0.2
printf 'clip' > "$out"
printf 'end %s\n' "$out" >> "$DIR/order.log"
"#,
    );
    let mut queue = Queue::new(engine);
    let first = queue
        .enqueue(Request::new(
            Link::parse(FIRST_CLIP).unwrap(),
            fixture.destination(),
        ))
        .unwrap();
    let second = queue
        .enqueue(Request::new(
            Link::parse(SECOND_CLIP).unwrap(),
            fixture.destination(),
        ))
        .unwrap();
    assert!(
        queue.needs_confirmation(),
        "two pending jobs need a decision on close"
    );

    assert!(matches!(
        run_until_done(&mut queue, first),
        JobState::Finished { .. }
    ));
    assert!(matches!(
        run_until_done(&mut queue, second),
        JobState::Finished { .. }
    ));
    assert!(queue.is_idle());
    assert_eq!(queue.active(), None);

    let first_output = fixture.staging("OneClip-1").join("download.mp4");
    let second_output = fixture.staging("TwoClip-2").join("download.mp4");
    assert_eq!(
        fixture.order(),
        vec![
            format!("start {}", first_output.display()),
            format!("end {}", first_output.display()),
            format!("start {}", second_output.display()),
            format!("end {}", second_output.display()),
        ],
        "the second download must wait for the first one"
    );
    assert_eq!(fixture.published().len(), 2);
}

#[test]
fn tick_never_waits_for_the_engine() {
    let fixture = Fixture::new("nonblocking");
    let engine = fixture.engine("sleep 0.5\nprintf 'clip' > \"$out\"\n");
    let mut queue = Queue::new(engine);
    let id = queue
        .enqueue(Request::new(
            Link::parse(FIRST_CLIP).unwrap(),
            fixture.destination(),
        ))
        .unwrap();

    let started = Instant::now();
    let mut ticks = 0u32;
    let mut slowest = Duration::ZERO;
    wait_for("the download to settle", || {
        let at = Instant::now();
        queue.tick();
        slowest = slowest.max(at.elapsed());
        ticks += 1;
        let state = queue.job(id)?.state().clone();
        state.is_terminal().then_some(())
    });
    assert!(
        started.elapsed() >= Duration::from_millis(450),
        "the queue waited for the engine instead of polling it"
    );
    assert!(ticks >= 5, "the queue advanced with {ticks} ticks");
    assert!(
        slowest < Duration::from_millis(250),
        "a tick blocked for {slowest:?}"
    );
}

#[test]
fn closing_stops_the_active_job_drops_pending_and_keeps_partials() {
    let fixture = Fixture::new("close");
    let engine = fixture.engine(
        r#"printf 'fragment' > download.mp4.part-Frag1
trap '' TERM
sleep 30
"#,
    );
    let mut queue = Queue::new(engine);
    let active = queue
        .enqueue(Request::new(
            Link::parse(VOD).unwrap(),
            fixture.destination(),
        ))
        .unwrap();
    let pending = queue
        .enqueue(Request::new(
            Link::parse(FIRST_CLIP).unwrap(),
            fixture.destination(),
        ))
        .unwrap();
    wait_for("the first job to write a fragment", || {
        queue.tick();
        fixture
            .staging("12345-1/download.mp4.part-Frag1")
            .is_file()
            .then_some(())
    });
    assert!(queue.needs_confirmation());
    assert!(
        queue.discard(active).is_err(),
        "a running job cannot lose its partial files"
    );

    queue.shutdown();

    assert!(
        queue.job(pending).is_none(),
        "the pending queue is forgotten"
    );
    let state = run_until_done(&mut queue, active);
    assert!(
        matches!(state, JobState::Cancelled),
        "closing stops the active download: {state:?}"
    );
    assert!(
        fixture
            .staging("12345-1")
            .join("download.mp4.part-Frag1")
            .is_file(),
        "the partial VOD fragments are kept"
    );
    assert!(queue.is_idle());
    assert!(fixture.published().is_empty());
}

#[test]
fn a_cancelled_vod_resumes_from_the_queue_with_its_partials() {
    let fixture = Fixture::new("resume");
    let engine = fixture.engine(
        r#"if [ "$count" -eq 1 ]; then
    printf 'fragment' > download.mp4.part-Frag1
  trap '' TERM
  sleep 30
fi
printf 'video' > "$out"
"#,
    );
    let mut queue = Queue::new(engine);
    let id = queue
        .enqueue(Request::new(
            Link::parse(VOD).unwrap(),
            fixture.destination(),
        ))
        .unwrap();
    wait_for("the download to write a fragment", || {
        queue.tick();
        fixture
            .staging("12345-1/download.mp4.part-Frag1")
            .is_file()
            .then_some(())
    });
    assert!(queue.cancel(id));
    assert!(matches!(
        run_until_done(&mut queue, id),
        JobState::Cancelled
    ));

    let job = queue.job(id).unwrap();
    assert!(job.resumable(), "kept fragments offer a resume");
    assert!(queue.retry(id));
    assert!(matches!(
        run_until_done(&mut queue, id),
        JobState::Finished { .. }
    ));

    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        attempts[0], attempts[1],
        "the resume reuses the same output"
    );
    assert_eq!(
        fs::read_to_string(fixture.destination().join("12345.mp4")).unwrap(),
        "video"
    );
}

#[test]
fn a_failed_clip_restarts_instead_of_resuming() {
    let fixture = Fixture::new("clip-restart");
    let engine = fixture.engine(
        r#"if [ "$count" -eq 1 ]; then
  printf 'partial' > "$out"
  printf 'ERROR: clip download interrupted\n' >&2
  exit 1
fi
printf 'clip' > "$out"
"#,
    );
    let mut queue = Queue::new(engine);
    let id = queue
        .enqueue(Request::new(
            Link::parse(FIRST_CLIP).unwrap(),
            fixture.destination(),
        ))
        .unwrap();

    let state = run_until_done(&mut queue, id);
    assert!(matches!(state, JobState::Failed { .. }), "{state:?}");
    assert!(
        !queue.job(id).unwrap().resumable(),
        "a clip always restarts from the beginning"
    );
    assert!(queue.retry(id));
    assert!(matches!(
        run_until_done(&mut queue, id),
        JobState::Finished { .. }
    ));

    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0], attempts[1]);
    assert_eq!(
        fs::read_to_string(fixture.destination().join("OneClip.mp4")).unwrap(),
        "clip",
        "the restarted clip replaces the partial file"
    );
    assert_eq!(fixture.published().len(), 1);
}

#[test]
fn pause_and_resume_control_the_same_group_and_keep_the_queue_occupied() {
    let fixture = Fixture::new("pause");
    let engine = fixture.engine(
        r#"sleep 30 &
printf '%s %s\n' "$$" "$!" > "$DIR/pids"
wait
"#,
    );
    let mut queue = Queue::new(engine);
    let request = Request::new(Link::parse(FIRST_CLIP).unwrap(), fixture.destination());
    let id = queue.enqueue(request.clone()).unwrap();
    let pending = queue.enqueue(request).unwrap();
    assert!(!queue.pause(id));
    let pids = wait_for("both processes", || {
        queue.tick();
        let line = fs::read_to_string(fixture.root.join("pids")).ok()?;
        let pids: Vec<_> = line.split_whitespace().map(str::to_owned).collect();
        (pids.len() == 2).then_some(pids)
    });
    let check_group = |paused| {
        wait_for("process group state", || {
            for pid in &pids {
                let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
                let state = stat.rsplit_once(") ")?.1.chars().next()?;
                if matches!(state, 'Z' | 'X') || (state == 'T') != paused {
                    return None;
                }
            }
            Some(())
        });
    };
    assert!(!queue.resume(id));
    assert!(queue.pause(id));
    check_group(true);
    queue.tick();
    queue.clear_terminal();
    assert_eq!(queue.active(), Some(id));
    assert!(queue.needs_confirmation());
    assert!(matches!(queue.job(id).unwrap().state(), JobState::Paused));
    assert!(matches!(queue.job(pending).unwrap().state(), JobState::Queued));
    assert!(!queue.pause(id));
    assert!(!queue.retry(id));
    assert!(queue.discard(id).is_err());
    assert!(queue.resume(id));
    check_group(false);
    assert!(matches!(queue.job(id).unwrap().state(), JobState::Running));
    assert_eq!(fixture.attempts().len(), 1);
    assert!(queue.pause(id));
    check_group(true);
    queue.shutdown();
    assert!(!queue.resume(id));
    assert!(matches!(run_until_done(&mut queue, id), JobState::Cancelled));
    assert!(queue.is_idle());
    assert!(fixture.published().is_empty());
}

#[test]
fn a_channel_retry_never_consumes_a_previous_broadcast() {
    let fixture = Fixture::new("channel-retry");
    let engine = fixture.engine(
        r#"if [ "$count" = 1 ]; then
  printf old > download.mp4.part-Frag1
  exit 1
fi
[ ! -e download.mp4.part-Frag1 ] || exit 2
printf new > "$out"
"#,
    );
    let mut queue = Queue::new(engine);
    let link = Link::parse("https://twitch.tv/example").unwrap();
    let id = queue.enqueue(Request::new(link, fixture.destination())).unwrap();
    assert!(matches!(run_until_done(&mut queue, id), JobState::Failed { .. }));
    assert!(!queue.job(id).unwrap().resumable());
    assert!(queue.retry(id));
    assert_eq!(queue.job(id).unwrap().transfer(), Default::default());
    assert!(matches!(run_until_done(&mut queue, id), JobState::Finished { .. }));
    assert_eq!(fs::read(fixture.destination().join("example.mp4")).unwrap(), b"new");
}

#[test]
fn unsupported_requests_are_rejected_before_a_job_exists() {
    let fixture = Fixture::new("reject");
    let mut queue = Queue::new(fixture.engine("exit 99\n"));
    let destination = fixture.destination();

    let clipped = Request::new(Link::parse(FIRST_CLIP).unwrap(), destination.clone())
        .with_section(Section::parse("15:00", "25:00").unwrap());
    let problem = queue.enqueue(clipped).unwrap_err();
    assert!(
        problem.detail.contains("clips download in full"),
        "{}",
        problem.detail
    );

    for format in ["", "1080p; rm -rf /", "..", "$(id)"] {
        let request = Request::new(Link::parse(VOD).unwrap(), destination.clone())
            .with_format(Some(format.to_owned()));
        assert!(
            queue.enqueue(request).is_err(),
            "{format:?} must not be handed to the engine"
        );
    }

    let no_destination = Request::new(Link::parse(VOD).unwrap(), PathBuf::new());
    assert!(queue.enqueue(no_destination).is_err());
    assert!(queue.is_empty(), "rejected requests never become jobs");
    assert!(
        fixture.attempts().is_empty(),
        "the engine was never started"
    );
}

#[test]
fn discarding_removes_only_app_owned_partials() {
    let fixture = Fixture::new("discard");
    let engine = fixture.engine(
        r#"if [ "$count" -eq 1 ]; then
    printf 'fragment' > download.mp4.part-Frag1
  printf 'ERROR: Connection reset\n' >&2
  exit 1
fi
printf 'video' > "$out"
"#,
    );
    let mut queue = Queue::new(engine);
    let keep = fixture.destination().join("12345.mp4");
    fs::write(&keep, "original").unwrap();
    let id = queue
        .enqueue(Request::new(
            Link::parse(VOD).unwrap(),
            fixture.destination(),
        ))
        .unwrap();
    assert!(matches!(
        run_until_done(&mut queue, id),
        JobState::Failed { .. }
    ));

    queue.discard(id).unwrap();

    assert!(
        !fixture.staging("12345-1").exists(),
        "app-owned partials are gone"
    );
    assert_eq!(
        fs::read_to_string(&keep).unwrap(),
        "original",
        "a user file in the destination is never touched"
    );
    assert!(matches!(
        queue.job(id).unwrap().state(),
        JobState::Discarded
    ));
    assert!(
        !queue.job(id).unwrap().resumable(),
        "nothing is left to resume after a discard"
    );

    assert!(queue.retry(id), "a discarded job can be attempted again");
    assert!(matches!(
        run_until_done(&mut queue, id),
        JobState::Finished { .. }
    ));
    assert_eq!(
        fs::read_to_string(fixture.destination().join("12345 (2).mp4")).unwrap(),
        "video"
    );
}

#[test]
fn vod_downloads_require_ffmpeg_while_clips_do_not() {
    if std::env::var_os("TDU_MISSING_FFMPEG_DOWNLOAD_TEST").is_some() {
        let fixture = Fixture::new("ffmpeg");
        let engine = fixture.write_engine(
            r#"out=
previous=
for argument in "$@"; do
  if [ "$previous" = -o ]; then out="$argument"; fi
  previous="$argument"
done
printf 'clip' > "$out"
"#,
        );
        let mut queue = Queue::new(engine);
        let vod = queue
            .enqueue(Request::new(
                Link::parse(VOD).unwrap(),
                fixture.destination(),
            ))
            .unwrap();
        match run_until_done(&mut queue, vod) {
            JobState::Failed { problem } => {
                assert_eq!(problem.kind, ProblemKind::Engine);
                assert!(problem.detail.contains("FFmpeg"), "{}", problem.detail);
            }
            other => panic!("unexpected state {other:?}"),
        }
        let clip = queue
            .enqueue(Request::new(
                Link::parse(FIRST_CLIP).unwrap(),
                fixture.destination(),
            ))
            .unwrap();
        assert!(matches!(
            run_until_done(&mut queue, clip),
            JobState::Finished { .. }
        ));
        return;
    }
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "vod_downloads_require_ffmpeg_while_clips_do_not"])
        .env("TDU_MISSING_FFMPEG_DOWNLOAD_TEST", "1")
        .env("PATH", "")
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
}

#[test]
fn fresh_queue_adopts_only_the_matching_vod_staging_and_keeps_fragments() {
    let fixture = Fixture::new("resume-vod");
    let engine = fixture.engine(r#"if [ "$count" = 1 ]; then
  printf 'fragment-one' > "$out.part-Frag1"
  exit 1
fi
printf 'assembled' > "$out"
"#);
    let request = Request::new(Link::parse(VOD).unwrap(), fixture.destination())
        .with_format(Some("720p60".into()));
    let mut first = Queue::new(engine);
    let id = first.enqueue(request.clone()).unwrap();
    assert!(matches!(run_until_done(&mut first, id), JobState::Failed { .. }));
    let staging = first.job(id).unwrap().staging().unwrap().to_path_buf();
    let name = staging.file_name().unwrap().to_str().unwrap().to_owned();
    assert!(staging.join("download.mp4.part-Frag1").exists());
    drop(first);

    let engine = fixture.engine(r#"printf 'assembled' > "$out""#);
    let mut fresh = Queue::new(engine);
    assert!(fresh.enqueue_resuming(request.clone().with_format(Some("1080p60".into())), &name).is_err());
    assert!(fresh.enqueue_resuming(Request::new(Link::parse(FIRST_CLIP).unwrap(), fixture.destination()), &name).is_err());
    assert!(fresh.enqueue_resuming(request.clone(), "../outside").is_err());
    let resumed = fresh.enqueue_resuming(request.clone(), &name).unwrap();
    assert_eq!(fresh.job(resumed).unwrap().staging(), Some(staging.as_path()));
    assert!(matches!(run_until_done(&mut fresh, resumed), JobState::Finished { .. }));
    assert_eq!(fixture.attempts().last().unwrap().windows(2).any(|a| a[0] == "-o" && PathBuf::from(&a[1]) == staging.join("download.mp4")), true);
    assert_eq!(fs::read(fixture.destination().join("12345.mp4")).unwrap(), b"assembled");

    // Once published, the identity marker is gone: leftover fragments cannot be adopted.
    assert!(staging.exists());
    assert!(!staging.join(".tdlp-resume").exists());
    let mut another = Queue::new(Engine::new("/unused"));
    assert!(another.enqueue_resuming(request, &name).is_err());
}

#[test]
fn repair_reassembles_existing_fragments_without_running_a_normal_download() {
    let fixture = Fixture::new("repair-merge");
    let engine = fixture.engine(r#"if [ "$count" = 1 ]; then
  printf 'fragment-one' > "$out.part-Frag1"
  exit 1
fi
target=
previous=
for argument in "$@"; do
  if [ "$previous" = --merge-fragments ]; then target="$argument"; fi
  previous="$argument"
done
[ -n "$target" ] || exit 9
printf 'repaired' > "$target"
"#);
    let mut queue = Queue::new(engine);
    let id = queue.enqueue(Request::new(Link::parse(VOD).unwrap(), fixture.destination())).unwrap();
    assert!(matches!(run_until_done(&mut queue, id), JobState::Failed { .. }));
    assert!(queue.job(id).unwrap().resumable());
    assert!(queue.repair(id));
    assert!(matches!(run_until_done(&mut queue, id), JobState::Finished { .. }));
    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 2);
    let args = &attempts[1];
    assert!(args.iter().any(|arg| arg == "--merge-fragments"), "{args:?}");
    assert!(!args.iter().any(|arg| arg == "-F" || arg == "--live-from-start"), "{args:?}");
    assert_eq!(fs::read(fixture.destination().join("12345.mp4")).unwrap(), b"repaired");
    assert!(!fixture.staging("12345-1").exists(), "private staging is cleaned after repair");
    assert!(!queue.repair(id), "a finished job needs no repair");
}
