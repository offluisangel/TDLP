use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
use twitch_dlp_ui::{
    AudioPolicy, Downloader, Engine, JobId, JobState, Link, Progress, Queue, Request, Section,
};

const VOD: &str = "https://www.twitch.tv/videos/12345";
const CLIP: &str = "https://clips.twitch.tv/ExampleClip";

/// Engine fixture: a shell script that records its arguments and imitates the
/// output shapes `twitch-dlp` 0.6.8 was observed to produce.
struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        static ID: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "tdu-download-{tag}-{}-{}",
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

    /// Engine that records arguments and counts its calls in `$DIR/count`.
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

    /// One recorded argument list per engine call.
    fn attempts(&self) -> Vec<Vec<String>> {
        let log = fs::read_to_string(self.root.join("args.log")).unwrap_or_default();
        log.split("---\n")
            .filter(|block| !block.trim().is_empty())
            .map(|block| block.lines().map(str::to_owned).collect())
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

fn alive(pid: u32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => match stat.rsplit_once(')').map(|(_, rest)| rest.trim_start()) {
            Some(rest) => !matches!(rest.chars().next(), Some('Z' | 'X') | None),
            None => false,
        },
        Err(_) => false,
    }
}

#[test]
fn vod_range_passes_the_engine_arguments_and_publishes_the_file() {
    let fixture = Fixture::new("vod-range");
    let engine = fixture.engine(
        r#"printf '[download] 50.0% of ~ 2.00MiB at 2.00MiB/s ETA 00:01 (frag 1/2)\n'
printf 'video' > "$out"
"#,
    );
    let mut queue = Queue::new(engine);
    let section = Section::parse("15:00", "25:00").unwrap();
    let id = queue
        .enqueue(
            Request::new(Link::parse(VOD).unwrap(), fixture.destination())
                .with_format(Some("480p30".to_owned()))
                .with_section(section),
        )
        .unwrap();

    let state = run_until_done(&mut queue, id);
    let staged = fixture.staging("12345-1").join("download.mp4");
    let published = fixture.destination().join("12345-00h15m00s-00h25m00s.mp4");

    assert_eq!(
        fixture.attempts(),
        vec![vec![
            VOD.to_owned(),
            "-f".to_owned(),
            "480p30".to_owned(),
            "-o".to_owned(),
            staged.display().to_string(),
            "--download-sections".to_owned(),
            "*00:15:00-00:25:00".to_owned(),
        ]],
        "the engine must receive the link, format, staging output and section"
    );
    match state {
        JobState::Finished { file } => assert_eq!(file, published),
        other => panic!("unexpected state {other:?}"),
    }
    assert_eq!(fs::read_to_string(&published).unwrap(), "video");
    assert_eq!(fixture.published(), vec![published]);
    assert!(
        !fixture.staging("12345-1").exists(),
        "an empty staging folder is app-owned and left tidy"
    );
}

#[test]
fn an_existing_file_in_the_destination_is_never_overwritten() {
    let fixture = Fixture::new("no-overwrite");
    let engine = fixture.engine("printf 'video' > \"$out\"\n");
    let mut queue = Queue::new(engine);
    let existing = fixture.destination().join("12345.mp4");
    fs::write(&existing, "original").unwrap();
    let id = queue
        .enqueue(Request::new(
            Link::parse(VOD).unwrap(),
            fixture.destination(),
        ))
        .unwrap();

    let state = run_until_done(&mut queue, id);
    let second = fixture.destination().join("12345 (2).mp4");

    match state {
        JobState::Finished { file } => assert_eq!(file, second),
        other => panic!("unexpected state {other:?}"),
    }
    assert_eq!(fs::read_to_string(&existing).unwrap(), "original");
    assert_eq!(fs::read_to_string(&second).unwrap(), "video");
}

#[test]
fn error_output_fails_the_job_even_with_a_zero_exit() {
    let fixture = Fixture::new("zero-exit-error");
    let engine = fixture.engine("printf 'ERROR: Could not fetch fragments\n' >&2\nexit 0\n");
    let mut queue = Queue::new(engine);
    let id = queue
        .enqueue(Request::new(
            Link::parse(CLIP).unwrap(),
            fixture.destination(),
        ))
        .unwrap();

    let state = run_until_done(&mut queue, id);

    match state {
        JobState::Failed { problem } => {
            assert!(
                problem.detail.contains("Could not fetch fragments"),
                "{}",
                problem.detail
            );
        }
        other => panic!("unexpected state {other:?}"),
    }
    assert!(
        fixture.published().is_empty(),
        "nothing is published on failure"
    );
}

#[test]
fn vod_fragments_report_progress_while_a_clip_stays_indeterminate() {
    let fixture = Fixture::new("progress");
    let engine = fixture.engine(
        r#"printf '[download] 30.0% of ~ 10.00MiB at 2.00MiB/s ETA 00:04 (frag 3/10)\n'
case "$1" in
  *ExampleClip) ;;
  *) sleep 0.4 ;;
esac
printf 'video' > "$out"
"#,
    );
    let mut queue = Queue::new(engine);
    let vod = queue
        .enqueue(Request::new(
            Link::parse(VOD).unwrap(),
            fixture.destination(),
        ))
        .unwrap();
    let observed = wait_for("a fragment counter", || {
        queue.tick();
        let progress = queue.job(vod)?.progress();
        (progress == Progress::Fragments { done: 3, total: 10 }).then_some(progress)
    });
    assert_eq!(observed.percent(), Some(30));
    assert!(matches!(
        run_until_done(&mut queue, vod),
        JobState::Finished { .. }
    ));
    assert_eq!(
        queue.job(vod).unwrap().progress(),
        Progress::Fragments { done: 3, total: 10 }
    );

    let clip = queue
        .enqueue(Request::new(
            Link::parse(CLIP).unwrap(),
            fixture.destination(),
        ))
        .unwrap();
    assert!(matches!(
        run_until_done(&mut queue, clip),
        JobState::Finished { .. }
    ));
    assert_eq!(queue.job(clip).unwrap().progress(), Progress::Indeterminate);
    let clip_args = fixture.attempts().pop().unwrap();
    assert!(
        !clip_args.iter().any(|arg| arg == "--download-sections"),
        "a clip is downloaded in full"
    );
    assert_eq!(
        clip_args,
        vec![
            CLIP.to_owned(),
            "-f".to_owned(),
            "best".to_owned(),
            "-o".to_owned(),
            fixture
                .staging("ExampleClip-2")
                .join("download.mp4")
                .display()
                .to_string(),
        ],
        "no format means the engine's own best pick"
    );
}

#[test]
fn transfers_measure_staged_media_and_only_report_active_estimates() {
    let fixture = Fixture::new("measure");
    let engine = fixture.engine(
        r#"printf data > download.mp4.part-Frag1
printf unrelated > notes
printf '[download] 25.0%% of ~ 1.00MiB at 1.50MiB/s ETA 01:04 (frag 1/4)\r'
sleep 30
"#,
    );
    let mut queue = Queue::new(engine);
    let id = queue.enqueue(Request::new(Link::parse(VOD).unwrap(), fixture.destination())).unwrap();
    assert_eq!(queue.job(id).unwrap().transfer(), Default::default());
    let transfer = wait_for("measured fragment", || {
        queue.tick();
        let transfer = queue.job(id)?.transfer();
        (transfer.bytes.is_some() && transfer.bytes_per_second.is_some()).then_some(transfer)
    });
    assert_eq!(transfer.bytes, Some(4));
    assert_eq!(transfer.bytes_per_second, Some(1_572_864));
    assert_eq!(transfer.eta_seconds, Some(64));
    assert!(queue.pause(id));
    let paused = queue.job(id).unwrap().transfer();
    assert_eq!(paused.bytes, Some(4));
    assert_eq!(paused.bytes_per_second, None);
    assert_eq!(paused.eta_seconds, None);
    assert!(queue.cancel(id));
    assert!(matches!(run_until_done(&mut queue, id), JobState::Cancelled));
    assert_eq!(queue.job(id).unwrap().transfer(), paused);
}

#[test]
fn clip_speed_uses_file_growth_without_guessing_a_total() {
    let fixture = Fixture::new("growth");
    let engine = fixture.engine(
        r#"printf start > "$out"
while [ ! -f "$DIR/go" ]; do sleep 0.05; done
printf more >> "$out"
while [ ! -f "$DIR/end" ]; do sleep 0.05; done
"#,
    );
    let mut queue = Queue::new(engine);
    let id = queue.enqueue(Request::new(Link::parse(CLIP).unwrap(), fixture.destination())).unwrap();
    wait_for("first sample", || {
        queue.tick();
        (queue.job(id)?.transfer().bytes == Some(5)).then_some(())
    });
    fs::write(fixture.root.join("go"), "").unwrap();
    let sample = wait_for("file growth", || {
        queue.tick();
        let sample = queue.job(id)?.transfer();
        (sample.bytes == Some(9)).then_some(sample)
    });
    assert!(sample.bytes_per_second.is_some_and(|rate| rate > 0));
    assert_eq!(sample.eta_seconds, None);
    fs::write(fixture.root.join("end"), "").unwrap();
    assert!(matches!(run_until_done(&mut queue, id), JobState::Finished { .. }));
    let finished = queue.job(id).unwrap().transfer();
    assert_eq!(finished.bytes, Some(9));
    assert_eq!(finished.bytes_per_second, None);
    assert_eq!(finished.eta_seconds, None);
}

#[test]
fn cancel_stops_the_engine_process_group_and_keeps_its_fragments() {
    let fixture = Fixture::new("cancel");
    let engine = fixture.engine(
        r#"printf 'fragment' > download.mp4.part-Frag1
sleep 30 &
printf '%s\n' "$!" > "$DIR/grandchild.pid"
trap '' TERM
sleep 30
"#,
    );
    let mut queue = Queue::new(engine);
    let id = queue
        .enqueue(Request::new(
            Link::parse(VOD).unwrap(),
            fixture.destination(),
        ))
        .unwrap();

    let pid_file = fixture.root.join("grandchild.pid");
    let grandchild: u32 = wait_for("the engine to start", || {
        queue.tick();
        fs::read_to_string(&pid_file)
            .ok()
            .and_then(|pid| pid.trim().parse().ok())
    });
    assert!(alive(grandchild), "the fixture starts a helper process");
    assert!(queue.cancel(id), "a running job can be cancelled");

    let state = run_until_done(&mut queue, id);
    assert!(
        matches!(state, JobState::Cancelled),
        "cancelling reports a cancellation, not a failure: {state:?}"
    );
    wait_for("the helper process to stop", || {
        (!alive(grandchild)).then_some(())
    });
    let job = queue.job(id).unwrap();
    assert!(
        fixture
            .staging("12345-1")
            .join("download.mp4.part-Frag1")
            .is_file(),
        "the VOD fragments are kept for a resume"
    );
    assert!(job.resumable(), "kept fragments make the job resumable");
    assert!(
        fixture.published().is_empty(),
        "a cancelled job publishes nothing"
    );
}

#[test]
fn retry_reuses_the_same_command_and_staging_output() {
    let fixture = Fixture::new("retry");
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
    assert!(queue.job(id).unwrap().resumable());
    assert!(queue.retry(id));
    assert!(matches!(
        run_until_done(&mut queue, id),
        JobState::Finished { .. }
    ));

    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 2, "the engine ran twice");
    assert_eq!(
        attempts[0], attempts[1],
        "a retry reuses the same command and the same staging output"
    );
    assert_eq!(
        fs::read_to_string(fixture.destination().join("12345.mp4")).unwrap(),
        "video"
    );
}

#[test]
fn a_failure_without_fragments_is_not_offered_as_a_resume() {
    let fixture = Fixture::new("no-fragments");
    let engine = fixture.engine("printf 'ERROR: Wrong link\n' >&2\nexit 0\n");
    let mut queue = Queue::new(engine);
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
    assert!(!queue.job(id).unwrap().resumable());
    assert!(
        queue.job(id).unwrap().can_retry(),
        "a plain retry is still offered"
    );
}

#[test]
fn minutes_are_a_duration_and_bounds_fit_the_engine_clock() {
    for (start, minutes, expected) in [
        ("", 5, "*00:00:00-00:05:00"),
        ("75", 10, "*01:15:00-01:25:00"),
        ("1:59:30", 1, "*01:59:30-02:00:30"),
    ] {
        assert_eq!(Section::from_minutes(start, minutes).unwrap().engine_arg(), expected);
    }
    for (start, minutes) in [("", 0), ("bad", 5), ("99:59:00", 1), ("", u32::MAX)] {
        assert!(Section::from_minutes(start, minutes).is_err());
    }
}

#[test]
fn channel_download_supports_an_open_range_and_positive_rate_limit() {
    let fixture = Fixture::new("live");
    let mut queue = Queue::new(fixture.engine(r#"printf 'video' > "$out""#));
    let request = Request::new(Link::parse("https://twitch.tv/example/").unwrap(), fixture.destination())
        .with_section(Section::parse("15:00", "inf").unwrap());
    assert_eq!(request.rate_limit(), None);
    assert!(queue.enqueue(request.clone().with_rate_limit(Some(0))).is_err());
    assert!(fixture.attempts().is_empty());
    let request = request.with_rate_limit(Some(512));
    assert_eq!(request.rate_limit(), Some(512));
    let id = queue.enqueue(request).unwrap();
    assert!(matches!(run_until_done(&mut queue, id), JobState::Finished { .. }));
    let args = fixture.attempts();
    assert_eq!(args.len(), 1);
    assert_eq!(&args[0][..5], ["https://www.twitch.tv/example", "--live-from-start", "-f", "best", "-o"]);
    assert_eq!(&args[0][6..], ["--download-sections", "*00:15:00-inf", "--limit-rate", "512K"]);
    assert_eq!(fixture.published(), [fixture.destination().join("example-00h15m00s-inf.mp4")]);
}

#[test]
fn channel_from_now_runs_streamlink_directly_and_publishes_transport_stream() {
    let fixture = Fixture::new("now");
    fixture.engine(r#"printf recording > "$out""#);
    fs::rename(fixture.root.join("engine"), fixture.root.join("streamlink")).unwrap();
    let mut queue = Queue::new(Engine::new("missing-twitch-dlp").with_env("PATH", &fixture.root));
    let request = Request::new(Link::parse("https://twitch.tv/Example/?ref=test").unwrap(), fixture.destination())
        .with_live_from_now(65);
    assert_eq!(request.live_from_now(), Some(65));
    let id = queue.enqueue(request).unwrap();
    let JobState::Finished { file } = run_until_done(&mut queue, id) else { panic!("capture failed") };
    assert_eq!(file, fixture.destination().join("Example.ts"));
    assert_eq!(fs::read(file).unwrap(), b"recording");
    assert_eq!(queue.job(id).unwrap().progress(), Progress::Indeterminate);
    let calls = fixture.attempts();
    assert_eq!(calls.len(), 1);
    assert_eq!(&calls[0][..4], ["--no-config", "--stream-segmented-duration", "01:05:00", "-o"]);
    assert!(calls[0][4].ends_with("/download.ts"));
    assert_eq!(&calls[0][5..], ["https://www.twitch.tv/example", "best"]);
}

#[test]
fn best_record_now_offline_preserves_the_canonical_diagnostic() {
    let fixture = Fixture::new("best-offline");
    fixture.engine(r#"
printf '%s\n' 'error: No playable streams found on this URL: https://edge.invalid/live?sig=never-show' >&2
exit 1
"#);
    fs::rename(fixture.root.join("engine"), fixture.root.join("streamlink")).unwrap();
    let mut queue = Queue::new(Engine::new("missing-twitch-dlp").with_env("PATH", &fixture.root));
    let request = Request::new(
        Link::parse("https://m.twitch.tv/Sample/?tracking=discard").unwrap(),
        fixture.destination(),
    ).with_live_from_now(1);
    let id = queue.enqueue(request).unwrap();
    let JobState::Failed { problem } = run_until_done(&mut queue, id) else {
        panic!("an offline channel must fail");
    };
    assert_eq!(problem.kind, twitch_dlp_ui::ProblemKind::Download);
    assert_eq!(problem.detail, "error: No playable streams found on this URL: https://www.twitch.tv/sample");
    let calls = fixture.attempts();
    assert_eq!(calls.len(), 1);
    assert_eq!(&calls[0][5..], ["https://www.twitch.tv/sample", "best"]);
    assert!(fixture.published().is_empty());
}

#[test]
fn exact_record_now_quality_never_falls_back_when_unavailable() {
    let fixture = Fixture::new("now-quality");
    fixture.engine(r#"
if [ "$7" = '720p60' ]; then
    printf '%s\n' "error: The specified stream(s) '$7' could not be found." >&2
    exit 1
fi
printf 'unexpected fallback' > "$out"
"#);
    fs::rename(fixture.root.join("engine"), fixture.root.join("streamlink")).unwrap();
    let mut queue = Queue::new(Engine::new("missing-twitch-dlp").with_env("PATH", &fixture.root));
    let request = Request::new(Link::parse("https://twitch.tv/Example/?ref=test").unwrap(), fixture.destination())
        .with_format(Some("720p60".into()))
        .with_live_from_now(1)
        .with_wait_minutes(Some(1));
    assert_eq!(request.format(), Some("720p60"));
    let id = queue.enqueue(request).unwrap();
    let JobState::Failed { problem, .. } = run_until_done(&mut queue, id) else {
        panic!("the unavailable selection must fail, not publish a different quality");
    };
    assert_eq!(fixture.attempts().len(), 1);
    assert_eq!(&fixture.attempts()[0][5..], ["https://www.twitch.tv/example", "720p60"]);
    assert!(fixture.published().is_empty());
    assert_eq!(problem.detail, "Streamlink could not find the selected quality (720p60).");
}

#[test]
fn incompatible_options_never_consume_a_queue_slot() {
    let fixture = Fixture::new("invalid-options");
    let mut queue = Queue::new(fixture.engine("exit 99"));
    let request = |url| Request::new(Link::parse(url).unwrap(), fixture.destination());
    let channel = request("https://twitch.tv/example");
    let now = channel.clone().with_live_from_now(1);
    let error = queue.enqueue(now.clone().with_format(Some("720p,best".into()))).unwrap_err();
    assert_eq!(error.kind, twitch_dlp_ui::ProblemKind::Link);
    assert_eq!(error.detail, "Choose a single Streamlink quality.");
    for invalid in [
        request(VOD).with_live_from_now(1),
        request(CLIP).with_live_from_now(1),
        channel.clone().with_live_from_now(0),
        channel.clone().with_live_from_now(6000),
        now.clone().with_rate_limit(Some(1)),
        now.clone().with_section(Section::from_minutes("", 1).unwrap()),
        now.clone().with_audio_policy(AudioPolicy::Off),
        now.clone().with_downloader(Downloader::Curl),
        now.clone().with_keep_fragments(true),
        now.with_format(Some("--help".into())),
        request(CLIP).with_audio_policy(AudioPolicy::Any),
        request(CLIP).with_keep_fragments(true),
    ] {
        assert_eq!(queue.enqueue(invalid).unwrap_err().kind, twitch_dlp_ui::ProblemKind::Link);
    }
    assert!(queue.is_empty());
    assert!(fixture.attempts().is_empty());
    let id = queue.enqueue(channel.with_section(Section::from_minutes("", 5).unwrap())).unwrap();
    assert_eq!(id.get(), 1);
    assert!(matches!(run_until_done(&mut queue, id), JobState::Failed { .. }));
    let args = &fixture.attempts()[0];
    assert_eq!(args[1], "--live-from-start");
    assert_eq!(&args[6..], ["--download-sections", "*00:00:00-00:05:00"]);
}

#[test]
fn vod_advanced_options_retain_fragments_without_overwriting_earlier_downloads() {
    let fixture = Fixture::new("options");
    let mut queue = Queue::new(fixture.engine(r#"printf video > "$out"
printf '%s' "$count" > "$out.part-Frag1""#));
    let request = Request::new(Link::parse(VOD).unwrap(), fixture.destination());
    assert_eq!(request.downloader(), Downloader::Fetch);
    assert_eq!(request.audio_policy(), AudioPolicy::Auto);
    assert!(!request.keep_fragments());
    for (index, (policy, arg)) in [
        (AudioPolicy::Quality, "quality"), (AudioPolicy::Any, "any"),
        (AudioPolicy::SameFormat, "same_format"), (AudioPolicy::Off, "off"),
    ].into_iter().enumerate() {
        let (downloader, name) = if index == 0 { (Downloader::Curl, "curl") } else { (Downloader::Aria2c, "aria2c") };
        let id = queue.enqueue(request.clone().with_downloader(downloader)
            .with_audio_policy(policy).with_keep_fragments(true).with_rate_limit(Some(128))).unwrap();
        let JobState::Finished { file } = run_until_done(&mut queue, id) else { panic!("VOD failed") };
        assert_eq!(&fixture.attempts()[index][5..], ["--limit-rate", "128K", "--downloader", name, "--unmute", arg, "--keep-fragments"]);
        queue.discard(id).unwrap();
        let fragment = file.with_extension("fragments").join("download.mp4.part-Frag1");
        assert_eq!(fs::read_to_string(fragment).unwrap(), (index + 1).to_string());
    }
    assert_eq!(fs::read(fixture.destination().join("12345.fragments/download.mp4.part-Frag1")).unwrap(), b"1");
}

#[test]
fn range_bounds_must_end_after_they_start() {
    let section = Section::parse("15:00", "25:00").unwrap();
    assert_eq!(section.start_seconds(), 900);
    assert_eq!(section.end_seconds(), 1500);
    assert_eq!(section.engine_arg(), "*00:15:00-00:25:00");
    assert_eq!(
        Section::parse("1:15:00", "2:05:30").unwrap().engine_arg(),
        "*01:15:00-02:05:30"
    );
    for (start, end) in [("25:00", "15:00"), ("15:00", "15:00"), ("15:00", "0:15:00")] {
        assert!(
            Section::parse(start, end).is_err(),
            "{start}–{end} must be rejected"
        );
    }
    for (start, end) in [
        ("", "15:00"),
        ("1:75", "25:00"),
        ("15", "25:00"),
        ("a:b", "c:d"),
    ] {
        assert!(
            Section::parse(start, end).is_err(),
            "{start}–{end} must be rejected"
        );
    }
}

#[test]
fn filename_templates_expand_metadata_escape_braces_and_reject_missing_or_unsafe_tokens() {
    use twitch_dlp_ui::resolve_filename;
    assert_eq!(
        resolve_filename("{title} - {uploader} [{id}] ({date})", "123", Some("A/B: live?"), Some("Channel"), Some("2026-12-29")).unwrap(),
        "A-B- live- - Channel [123] (2026-12-29)"
    );
    assert_eq!(resolve_filename("{{literal}} {id}", "clip", None, None, None).unwrap(), "{literal} clip");
    assert!(resolve_filename("  ..  ", "1", None, None, None).is_err());
    assert!(resolve_filename("{title}", "1", None, None, None).unwrap_err().detail.contains("title"));
    assert!(resolve_filename("{unknown}", "1", None, None, None).is_err());
    assert!(resolve_filename("{id", "1", None, None, None).is_err());
    assert!(resolve_filename("}", "1", None, None, None).is_err());
    assert!(resolve_filename("{title}", "1", Some("  "), None, None).is_err());
}

#[test]
fn custom_filename_is_sanitized_published_without_overwrite_and_keeps_range_suffix() {
    let fixture = Fixture::new("template-name");
    let engine = fixture.engine(r#"printf video > "$out""#);
    let mut queue = Queue::new(engine);
    let request = Request::new(Link::parse(VOD).unwrap(), fixture.destination())
        .with_section(Section::parse("00:00", "00:10").unwrap())
        .with_filename(Some(twitch_dlp_ui::resolve_filename("{title} [{id}]", "12345", Some("My: VOD?"), None, None).unwrap()));
    let first = queue.enqueue(request.clone()).unwrap();
    assert!(matches!(run_until_done(&mut queue, first), JobState::Finished { .. }));
    let second = queue.enqueue(request).unwrap();
    assert!(matches!(run_until_done(&mut queue, second), JobState::Finished { .. }));
    let published = fixture.published();
    assert!(published.iter().any(|p| p.file_name().unwrap().to_string_lossy() == "My- VOD- [12345]-00h00m00s-00h00m10s.mp4"), "{published:?}");
    assert!(fixture.destination().join("My- VOD- [12345]-00h00m00s-00h00m10s (2).mp4").exists());
    assert!(engine_rejects_bad_template(&fixture));
}

fn engine_rejects_bad_template(fixture: &Fixture) -> bool {
    let mut queue = Queue::new(Engine::new("/unused"));
    queue.enqueue(Request::new(Link::parse(VOD).unwrap(), fixture.destination()).with_filename(Some("../escape".into()))).is_err()
        && queue.enqueue(Request::new(Link::parse(VOD).unwrap(), fixture.destination()).with_wait_minutes(Some(5))).is_err()
        && queue.enqueue(Request::new(Link::parse("https://www.twitch.tv/example").unwrap(), fixture.destination()).with_wait_minutes(Some(0))).is_err()
        && queue.enqueue(Request::new(Link::parse("https://www.twitch.tv/example").unwrap(), fixture.destination()).with_wait_minutes(Some(1441))).is_err()
        && queue.enqueue(Request::new(Link::parse("https://www.twitch.tv/example").unwrap(), fixture.destination()).with_wait_minutes(Some(5))).is_ok()
}
