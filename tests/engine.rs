use twitch_dlp_ui::{Link, LinkKind};

#[cfg(unix)]
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
#[cfg(unix)]
use twitch_dlp_ui::{Engine, ProblemKind};

#[cfg(unix)]
#[test]
fn public_metadata_uses_only_the_media_identifier_and_returns_optional_fields() {
    let fixture = r#"
        Date.now = () => Date.parse('2026-01-21T00:25:30Z');
        globalThis.fetch = async (url, options) => {
            const assert = require('node:assert/strict');
            if (url.startsWith('https://sullygnome.com/api/')) {
                assert.equal(options.redirect, 'error');
                assert.ok(options.signal);
                assert.equal(options.headers, undefined);
                assert.equal(options.body, undefined);
                if (url.endsWith('/standardsearch/example')) return Response.json([
                    {itemtype:1, siteurl:'other', value:1},
                    {itemtype:1, siteurl:'example', value:42},
                ]);
                if (url.endsWith('/standardsearch/absent')) return Response.json([]);
                assert.equal(url, 'https://sullygnome.com/api/tables/channeltables/streams/365/42/%20/1/1/desc/0/100');
                return Response.json({data:[
                    {streamId:12345, startDateTime:'2025-12-31T00:00:00Z'},
                    {streamId:67890, startDateTime:'2026-02-10T12:00:00Z', length:95},
                ]});
            }
            const [query] = JSON.parse(options.body);
            const {operationName, variables} = query;
            assert.equal(url, 'https://gql.twitch.tv/gql');
            assert.equal(options.method, 'POST');
            assert.deepEqual(Object.keys(options.headers), ['Client-Id']);
            assert.ok(options.signal);
            const data = {};
            if (operationName === 'VideoMetadata') {
                assert.deepEqual(variables, {videoID: '12345', channelLogin: ''});
                data.video = {title:'One\nTwo 🎮', owner:{displayName:'Sam'},
                    createdAt:'2026-01-20T10:00:00Z', lengthSeconds:3610};
            } else if (operationName === 'ShareClipRenderStatus') {
                assert.deepEqual(variables, {slug:'ExampleClip'});
                data.clip = {title:'Clip', broadcaster:{login:'sam'}, durationSeconds:12};
            } else if (operationName === 'StreamMetadata') {
                assert.deepEqual(variables, {channelLogin:'sam'});
                data.user = {stream:{createdAt:'2026-01-21T00:00:00Z'}, lastBroadcast:{title:'Live'}};
            }
            return Response.json([{data}]);
        };
    "#;
    let fake = Fake::new(r#"
        test "$1 $2 $3 $4 $5" = 'exec node@22 -- node -e' || exit 1
        shift 5
        exec node -e "$FIXTURE
$1" "$2" "$3" "$4"
    "#);
    let engine = fake.engine()
        .with_prefix(["exec", "node@22", "--", "twitch-dlp"].map(Into::into))
        .with_env("FIXTURE", fixture);
    let stop = std::sync::atomic::AtomicBool::new(false);
    let lookup = |url| engine.metadata_fields_until_cancelled(&Link::parse(url).unwrap(), &stop);
    let vod = ["One Two 🎮", "Sam", "2026-01-20", "3610"];
    for (url, expected) in [
        (VOD, vod),
        ("https://twitch.tv/example/v12345?share=1", vod),
        ("https://player.twitch.tv/?video=v12345", vod),
        (CLIP, ["Clip", "sam", "", "12"]),
        ("https://twitch.tv/Sam", ["Live", "sam", "2026-01-21", "1530"]),
    ] {
        assert_eq!(lookup(url).unwrap(), expected);
    }
    for url in [TRACKER, "https://www.twitchtracker.com/Example/streams/67890/?share=1#vod"] {
        assert_eq!(lookup(url).unwrap(), ["", "example", "2026-02-10", "5700"]);
    }
    assert!(lookup("https://twitchtracker.com/example/streams/999").is_none());
    assert!(lookup("https://twitchtracker.com/absent/streams/12345").is_none());
    assert!(lookup("https://twitch.tv/videos/999").is_none());
    stop.store(true, Ordering::Release);
    assert!(lookup(VOD).is_none());
}

const VOD: &str = "https://www.twitch.tv/videos/12345";
const TRACKER: &str = "https://twitchtracker.com/example/streams/67890";
const CLIP: &str = "https://clips.twitch.tv/ExampleClip";

#[cfg(unix)]
struct Fake(PathBuf);
#[cfg(unix)]
impl Fake {
    fn new(body: &str) -> Self {
        static ID: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "tdu-engine-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let bin = root.join("engine");
        fs::write(&bin, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        Self(root)
    }
    fn engine(&self) -> Engine {
        Engine::new(self.0.join("engine"))
    }
}
#[cfg(unix)]
impl Drop for Fake {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn recognized_links_share_the_entry_point() {
    for (address, kind) in [
        (VOD, LinkKind::Vod),
        (TRACKER, LinkKind::Vod),
        (CLIP, LinkKind::Clip),
        (
            "https://www.twitch.tv/example/clip/ExampleClip",
            LinkKind::Clip,
        ),
    ] {
        let link = Link::parse(address).unwrap();
        assert_eq!(link.kind(), kind);
        assert_eq!(link.as_str(), address);
    }
    assert!(Link::parse("https://twitch.tv.example.org/videos/123").is_err());
    assert!(!Link::parse(VOD).unwrap().is_live());
}

#[cfg(unix)]
#[test]
fn channel_formats_use_the_live_vod_not_streamlink() {
    let fake = Fake::new(
        r#"
test "$#" -eq 3 && test "$1" = https://www.twitch.tv/example_1 &&
test "$2" = --live-from-start && test "$3" = -F || exit 99
if [ -n "$OFFLINE" ]; then echo "$OFFLINE" >&2; exit 0; fi
echo '│ (index) │ format_id │ resolution │'
echo '│ 0 │ 720p │ 1280x720 │'
"#,
    );
    let address = "https://m.twitch.tv/Example_1/?share=1";
    let link = Link::parse(address).unwrap();
    assert!(link.is_live());
    assert_eq!(link.kind(), LinkKind::Vod);
    assert_eq!(link.as_str(), address);
    assert_eq!(fake.engine().formats(&link).unwrap()[0].id, "720p");

    for path in ["videos", "Directory", "settings", "search", "clip", "bad-name", "a/b"] {
        assert!(Link::parse(&format!("https://twitch.tv/{path}")).is_err());
    }
    for message in [
        "[download] The channel is not currently live",
        "[live-from-start] Cannot find the playlist",
    ] {
        let offline = fake.engine().with_env("OFFLINE", message);
        let problem = offline.formats(&link).unwrap_err();
        assert_eq!(problem.kind, ProblemKind::Unavailable, "{problem}");
        assert_eq!(problem.detail, message);
    }
}

#[cfg(unix)]
#[test]
fn verification_reports_a_present_but_broken_engine() {
    let ok = Fake::new("test \"$1\" = --version || exit 99; printf '0.6.8\\n'");
    assert_eq!(ok.engine().verify().unwrap(), "0.6.8");
    let broken = Fake::new("echo 'Node is missing' >&2; exit 1");
    let failure = broken.engine().verify().unwrap_err();
    assert_eq!(failure.kind, ProblemKind::Engine);
    assert!(failure.detail.contains("Node is missing"));
}

#[cfg(unix)]
#[test]
fn reports_vod_dependency_separately_when_ffmpeg_is_missing() {
    if std::env::var_os("TDU_MISSING_FFMPEG_TEST").is_some() {
        let fake = Fake::new("printf '0.6.8\\n'");
        assert_eq!(fake.engine().verify().unwrap(), "0.6.8");
        let failure = fake.engine().verify_vod_support().unwrap_err();
        assert_eq!(failure.kind, ProblemKind::Engine);
        assert!(failure.detail.contains("FFmpeg"));
        return;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "reports_vod_dependency_separately_when_ffmpeg_is_missing",
        ])
        .env("TDU_MISSING_FFMPEG_TEST", "1")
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

#[cfg(unix)]
#[test]
fn query_passes_link_and_returns_only_actual_playable_formats() {
    let fake = Fake::new(
        r#"
test "$#" -eq 2 && test "$2" = -F || exit 99
case "$1" in
    */videos/12345|*/streams/67890|*/ExampleClip) ;;
    *) exit 98 ;;
esac
printf '%s\n' 'Downloading formats' \
'│ (index) │ format_id │ resolution │ fps │ total_bitrate │ source │' \
'│ 0 │ '\''Audio_Only'\'' │ '\''audio only'\'' │ null │ '\''311k'\'' │ null │' \
'│ 1 │ '\''480p30'\'' │ '\''852x480'\'' │ 30 │ '\''1543k'\'' │ null │' \
'│ 2 │ '\''720p60'\'' │ '\''1280x720'\'' │ 60 │ '\''3435k'\'' │ null │' \
'│ 3 │ '\''1080p60'\'' │ '\''1920x1080'\'' │ 60 │ '\''6263k'\'' │ true │'
"#,
    );
    for address in [
        VOD,
        TRACKER,
        CLIP,
        "https://www.twitchtracker.com/example/streams/67890/?utm_source=share#vod",
    ] {
        let formats = fake
            .engine()
            .formats(&Link::parse(address).unwrap())
            .unwrap();
        assert_eq!(formats.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["1080p60", "720p60", "480p30", "Audio_Only"]);
        assert_eq!(formats[0].resolution.as_deref(), Some("1920x1080"));
        assert_eq!(formats[3].resolution.as_deref(), Some("audio only"));
    }
}

#[cfg(unix)]
#[test]
fn query_distinguishes_failed_listing_from_unavailable_media() {
    let link = Link::parse(VOD).unwrap();
    let listing = Fake::new("echo 'ERROR: Cannot get video formats' >&2; exit 0");
    let unavailable = Fake::new("echo 'ERROR: Clip not found' >&2; exit 0");
    let bad_link = Fake::new("echo 'ERROR: Wrong link' >&2; exit 0");
    assert_eq!(
        bad_link.engine().formats(&link).unwrap_err().kind,
        ProblemKind::Link
    );
    assert_eq!(
        listing.engine().formats(&link).unwrap_err().kind,
        ProblemKind::Listing
    );
    assert_eq!(
        unavailable.engine().formats(&link).unwrap_err().kind,
        ProblemKind::Unavailable
    );
}

#[cfg(unix)]
#[test]
fn transient_browser_listing_failure_retries_once_without_retrying_other_errors() {
    let fake = Fake::new(r#"
if [ "$2" = -F ]; then
  count=0
  [ ! -f "$0.count" ] || count=$(cat "$0.count")
  count=$((count + 1))
  printf '%s' "$count" > "$0.count"
  if [ "$count" = 1 ]; then
    echo 'ERROR: [webbrowser] Failed to get websocket URL' >&2
    exit 1
  fi
  printf '%s\n' '│ (index) │ format_id │ resolution │ fps │ total_bitrate │ source │' \
    '│ 0 │ '\''720p60'\'' │ '\''1280x720'\'' │ 60 │ '\''3435k'\'' │ null │'
  exit 0
fi
exit 2
"#);
    let links = Link::parse(TRACKER).unwrap();
    assert_eq!(fake.engine().formats(&links).unwrap()[0].id, "720p60");
    assert_eq!(fs::read_to_string(fake.0.join("engine.count")).unwrap(), "2");
    let permanent = Fake::new(r#"count=0
[ ! -f "$0.count" ] || count=$(cat "$0.count")
printf '%s' $((count + 1)) > "$0.count"
echo 'ERROR: [webbrowser] Failed to launch Chromium' >&2
exit 1
"#);
    assert!(permanent.engine().formats(&links).is_err());
    assert_eq!(fs::read_to_string(permanent.0.join("engine.count")).ok(), Some("2".into()));
}

#[cfg(unix)]
#[test]
fn browser_extra_arguments_reach_formats_but_not_the_version_or_metadata_probe() {
    let fake = Fake::new(r#"
if [ "$*" = "--version" ]; then printf '0.6.8\n'; exit 0; fi
case "$*" in
  *"--webbrowser-headless yes"*"--webbrowser-timeout 20"*"--webbrowser-cdp-port 9333"*"--webbrowser-executable /opt/chromium"*)
    printf '%s\n' '│ (index) │ format_id │ resolution │ fps │ total_bitrate │ source │' \
      '│ 0 │ '\''720p60'\'' │ '\''1280x720'\'' │ 60 │ '\''3435k'\'' │ null │'
    exit 0;;
esac
exit 9
"#);
    let engine = fake.engine().with_extra_args(
        ["--webbrowser-headless", "yes", "--webbrowser-timeout", "20", "--webbrowser-cdp-port", "9333", "--webbrowser-executable", "/opt/chromium"]
            .map(std::ffi::OsString::from),
    );
    assert_eq!(engine.verify().unwrap(), "0.6.8");
    let formats = engine.formats(&Link::parse(VOD).unwrap()).unwrap();
    assert_eq!(formats[0].id, "720p60");
}
