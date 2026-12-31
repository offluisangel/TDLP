#![cfg(windows)]

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};
use twitch_dlp_ui::{Engine, JobState, Link, Queue, Request};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "tdlp-windows-media-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("out")).expect("create isolated fixture directory");
        Self(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn destination(&self) -> PathBuf {
        self.path("out")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn wait_for<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn run_until_done(queue: &mut Queue, id: twitch_dlp_ui::JobId) -> JobState {
    wait_for("the download to settle", || {
        queue.tick();
        let state = queue.job(id)?.state().clone();
        state.is_terminal().then_some(state)
    })
}

fn quote_ps(path: &Path) -> String {
    path.to_string_lossy().replace('\'', "''")
}

fn run_checked(program: &Path, args: &[&str]) {
    let output = Command::new(program)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("could not start {}: {error}", program.display()));
    assert!(
        output.status.success(),
        "{} {:?} failed ({}): {}",
        program.display(),
        args,
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "requires Windows FFmpeg and FFprobe on PATH"]
fn queue_completes_and_repairs_synthetic_silent_fragments_with_real_ffmpeg() {
    let fixture = Fixture::new();
    let ffmpeg = PathBuf::from("ffmpeg.exe");
    let ffprobe = PathBuf::from("ffprobe.exe");
    run_checked(&ffmpeg, &["-version"]);
    run_checked(&ffprobe, &["-version"]);

    let engine_script = fixture.path("fake-twitch-dlp.ps1");
    let log = quote_ps(&fixture.path("engine-args.log"));
    let ffmpeg_arg = quote_ps(&ffmpeg);
    let script = format!(
        r#"$ErrorActionPreference = 'Stop'
$args | Add-Content -LiteralPath '{log}'
$merge = [Array]::IndexOf($args, '--merge-fragments')
if ($merge -ge 0) {{
    $output = [string]$args[$merge + 1]
    $staging = Split-Path -Parent $output
    $concat = Join-Path $staging 'fragments.txt'
    @("file '$staging/download.mp4.part-Frag1'", "file '$staging/download.mp4.part-Frag2'") | Set-Content -LiteralPath $concat -Encoding ascii
    & '{ffmpeg_arg}' -hide_banner -loglevel error -y -f concat -safe 0 -i $concat -c copy $output
    if ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}
    exit 0
}}
$previous = ''
$output = $null
foreach ($argument in $args) {{
    if ($previous -eq '-o') {{ $output = [string]$argument }}
    $previous = [string]$argument
}}
if (-not $output) {{ throw 'normal download did not include -o output' }}
if ($args -contains 'https://clips.twitch.tv/LocalSyntheticClip') {{
    & '{ffmpeg_arg}' -hide_banner -loglevel error -y -f lavfi -i 'color=c=black:s=160x90:r=10:d=1' -an -c:v mpeg4 -pix_fmt yuv420p $output
    exit $LASTEXITCODE
}}
$staging = Split-Path -Parent $output
foreach ($number in 1, 2) {{
    $fragment = Join-Path $staging "download.mp4.part-Frag$number"
    & '{ffmpeg_arg}' -hide_banner -loglevel error -y -f lavfi -i 'color=c=black:s=160x90:r=10:d=1' -an -c:v mpeg2video -f mpegts $fragment
    if ($LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }}
}}
exit 1
"#
    );
    fs::write(&engine_script, script).expect("write deterministic native downloader fixture");

    let powershell = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .expect("SystemRoot is set")
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let engine = Engine::new(powershell).with_prefix([
        OsString::from("-NoProfile"),
        OsString::from("-NonInteractive"),
        OsString::from("-ExecutionPolicy"),
        OsString::from("Bypass"),
        OsString::from("-File"),
        engine_script.into_os_string(),
    ]);
    let mut queue = Queue::new(engine);
    let clip = queue
        .enqueue(Request::new(
            Link::parse("https://clips.twitch.tv/LocalSyntheticClip").unwrap(),
            fixture.destination(),
        ))
        .expect("enqueue synthetic clip request");
    let clip_file = fixture.destination().join("LocalSyntheticClip.mp4");
    match run_until_done(&mut queue, clip) {
        JobState::Finished { file } => assert_eq!(file, clip_file),
        other => panic!("synthetic download did not finish: {other:?}"),
    }
    assert!(clip_file.is_file());

    let id = queue
        .enqueue(Request::new(
            Link::parse("https://www.twitch.tv/videos/12345").unwrap(),
            fixture.destination(),
        ))
        .expect("enqueue synthetic VOD request");

    assert!(matches!(run_until_done(&mut queue, id), JobState::Failed { .. }));
    let job = queue.job(id).expect("failed job remains in queue");
    assert!(job.resumable(), "generated fragments should be repairable");
    let staging = job.staging().expect("job has isolated staging directory").to_owned();
    assert!(staging.join("download.mp4.part-Frag1").is_file());
    assert!(staging.join("download.mp4.part-Frag2").is_file());

    assert!(queue.repair(id), "repair accepts the generated fragments");
    let state = run_until_done(&mut queue, id);
    let published = fixture.destination().join("12345.mp4");
    match state {
        JobState::Finished { file } => assert_eq!(file, published),
        other => panic!("repair did not finish: {other:?}"),
    }
    assert!(published.is_file());
    run_checked(
        &ffprobe,
        &[
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_type,width,height",
            "-of",
            "default=noprint_wrappers=1",
            published.to_str().expect("UTF-8 temporary path"),
        ],
    );
    let probe = Command::new(&ffprobe)
        .args([
            "-v", "error", "-show_entries", "stream=codec_type", "-of", "csv=p=0",
        ])
        .arg(&published)
        .output()
        .expect("run FFprobe on repaired output");
    assert!(probe.status.success(), "FFprobe could not read repaired output");
    assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), "video");

    let arguments = fs::read_to_string(fixture.path("engine-args.log")).unwrap();
    assert!(arguments.contains("--merge-fragments"), "repair arguments: {arguments}");
    let published_files = fixture
        .destination()
        .read_dir()
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .count();
    assert_eq!(published_files, 2);
}
