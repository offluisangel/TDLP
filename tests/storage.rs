#[path = "../src/app/storage.rs"]
pub mod storage;

use std::{fs, io, path::PathBuf};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use storage::{Record, Session, load, save};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        for index in 0..1000 {
            let name = format!("storage-{}-{index}", std::process::id());
            let path = std::env::temp_dir().join(name);
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        }
        panic!("no available scratch directory")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn session() -> Session {
    Session {
        quality: "720p60".into(),
        destination: "/Vídeos/one\ttwo\nthree".into(),
        executable: "/local tools/twitch-dlp".into(),
        node: "22.1.0".into(),
        name_template: "{title} [{id}]".into(),
        browser_headless: true,
        browser_executable: "/opt/chromium".into(),
        browser_timeout: 20,
        browser_port: 9333,
        records: vec![
            Record {
                link: "https://www.twitch.tv/videos/123".into(),
                format: "best".into(),
                start: Some("60".into()),
                end: Some("inf".into()),
                rate: Some(1024),
                destination: "/pending".into(),
                state: "Paused".into(),
                file: None,
                staging: Some("123-1".into()),
                stem: Some("Title [123]".into()),
                ..Record::default()
            },
            Record {
                link: "https://clips.twitch.tv/Foo".into(),
                format: "720p60".into(),
                destination: "/done".into(),
                state: "Finished".into(),
                file: Some("/done/clip.mp4".into()),
                ..Record::default()
            },
        ],
    }
}

#[test]
fn round_trips_preferences_queue_and_history_then_replaces_snapshot() {
    let scratch = Scratch::new();
    let dir = scratch.0.join("app");
    assert_eq!(load(&dir).unwrap(), Session::default());
    assert!(!dir.exists());
    save(&dir, &session()).unwrap();
    assert_eq!(load(&dir).unwrap(), session());
    let path = dir.join("session");
    #[cfg(unix)]
    {
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    }
    let previous = dir.join("previous");
    fs::hard_link(&path, &previous).unwrap();
    let before = fs::read(&previous).unwrap();
    save(&dir, &Session::default()).unwrap();
    assert_eq!(load(&dir).unwrap(), Session::default());
    assert_eq!(fs::read(previous).unwrap(), before);
}

#[cfg(windows)]
#[test]
fn uses_local_app_data_and_preserves_windows_paths_and_public_link_identity() {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
    assert!(local.is_absolute());
    assert_eq!(storage::directory(), Some(local.join("twitch-dlp-ui")));

    let scratch = Scratch::new();
    let dir = scratch.0.join("state");
    let mut data = session();
    data.destination = r"C:\Users\Example\Videos\Twitch Clips".into();
    data.browser_executable = r"C:\Program Files\Chromium\chrome.exe".into();
    data.records[0].link = "https://www.twitch.tv/videos/123?token=private#private".into();
    data.records[0].state = "Pending".into();
    data.records[0].destination = data.destination.clone();
    save(&dir, &data).unwrap();
    data.records[0].link = "https://www.twitch.tv/videos/123".into();
    assert_eq!(load(&dir).unwrap(), data);
    assert!(!fs::read_to_string(dir.join("session")).unwrap().contains("private"));
}

#[test]
fn loads_v1_with_default_options_and_upgrades_on_save() {
    let scratch = Scratch::new();
    let path = scratch.0.join("session");
    let legacy = concat!(
        "twitch-dlp-ui/1\0\0\0\0\0", "1\0",
        "https://www.twitch.tv/videos/123\0best\0", "60\0inf\0", "1024\0/pending\0\0Paused\0"
    );
    fs::write(&path, legacy).unwrap();
    let mut legacy_record = session().records.remove(0);
    legacy_record.staging = None;
    legacy_record.stem = None;
    let expected = Session {
        records: vec![legacy_record],
        ..Session::default()
    };
    assert_eq!(load(&scratch.0).unwrap(), expected);
    save(&scratch.0, &expected).unwrap();
    assert!(fs::read(&path).unwrap().starts_with(b"twitch-dlp-ui/4\0"));
    assert_eq!(load(&scratch.0).unwrap(), expected);
}

#[test]
fn round_trips_live_and_advanced_options_per_record() {
    let scratch = Scratch::new();
    let mut data = session();
    for (downloader, audio) in [
        ("fetch", "auto"),
        ("curl", "quality"),
        ("aria2c", "any"),
        ("", "same_format"),
        ("fetch", "off"),
    ] {
        data.records.push(Record {
            link: "https://www.twitch.tv/example".into(),
            live_minutes: Some(45),
            downloader: downloader.into(),
            audio_policy: audio.into(),
            keep_fragments: true,
            ..Record::default()
        });
    }
    save(&scratch.0, &data).unwrap();
    assert_eq!(load(&scratch.0).unwrap(), data);
}

#[test]
fn rejects_invalid_options_on_load_and_before_replacing_a_snapshot() {
    let scratch = Scratch::new();
    let path = scratch.0.join("session");
    save(&scratch.0, &session()).unwrap();
    let previous = fs::read(&path).unwrap();
    for (downloader, audio) in [("wget", "auto"), ("curl", "best")] {
        let mut data = session();
        data.records[1].downloader = downloader.into();
        data.records[1].audio_policy = audio.into();
        let err = save(&scratch.0, &data).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&path).unwrap(), previous);
    }
    let mut data = session();
    data.records[1].downloader = "curl".into();
    data.records[1].audio_policy = "auto".into();
    save(&scratch.0, &data).unwrap();
    let valid = fs::read_to_string(&path).unwrap();
    for (known, invalid) in [("curl", "wget"), ("auto", "best")] {
        fs::write(&path, valid.replace(known, invalid)).unwrap();
        assert_eq!(load(&scratch.0).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}

#[test]
fn retains_only_public_link_identity_including_player_video_id() {
    let scratch = Scratch::new();
    let mut data = session();
    data.records[0].link = "https://player.twitch.tv/?video=v123&token=secret#secret".into();
    data.records[1].link.push_str("?auth=secret#secret");
    save(&scratch.0, &data).unwrap();
    data.records[0].link = "https://player.twitch.tv/?video=v123".into();
    data.records[1].link = "https://clips.twitch.tv/Foo".into();
    assert_eq!(load(&scratch.0).unwrap(), data);
    let stored = fs::read_to_string(scratch.0.join("session")).unwrap();
    assert!(!stored.contains("secret"));
}

#[test]
fn rejects_invalid_or_oversized_saves_without_losing_previous_session() {
    let scratch = Scratch::new();
    save(&scratch.0, &session()).unwrap();
    for link in ["https://user:pass@twitch.tv/videos/123", "file:///tmp/abc"] {
        let mut data = session();
        data.records[0].link = link.into();
        assert!(save(&scratch.0, &data).is_err());
    }
    for destination in ["bad\0field".into(), "a".repeat(5_000_000)] {
        let mut data = session();
        data.destination = destination;
        assert!(save(&scratch.0, &data).is_err());
    }
    assert_eq!(load(&scratch.0).unwrap(), session());
}

#[test]
fn rejects_truncated_oversized_and_symlinked_data() {
    let scratch = Scratch::new();
    let path = scratch.0.join("session");
    save(&scratch.0, &session()).unwrap();
    let bytes = fs::read(&path).unwrap();
    for end in 0..bytes.len() {
        fs::write(&path, &bytes[..end]).unwrap();
        assert_eq!(load(&scratch.0).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
    fs::write(&path, vec![0; 5_000_000]).unwrap();
    assert_eq!(load(&scratch.0).unwrap_err().kind(), io::ErrorKind::InvalidData);
    #[cfg(unix)]
    {
        let other = scratch.0.join("other");
        fs::rename(&path, &other).unwrap();
        fs::write(&other, &bytes).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(load(&scratch.0).is_err());
        assert_eq!(fs::read(&other).unwrap(), bytes);
    }
}

#[test]
fn loads_v2_without_new_resume_fields_and_round_trips_v3() {
    let scratch = Scratch::new();
    let path = scratch.0.join("session");
    let legacy = concat!(
        "twitch-dlp-ui/2\0", "720p60\0", "/dest\0", "/tool\0", "22\0", "1\0",
        "https://www.twitch.tv/videos/123\0", "1080\0", "10\0", "inf\0", "512\0", "/dest\0", "\0", "Pending\0",
        "30\0", "curl\0", "quality\0", "true\0"
    );
    fs::write(&path, legacy).unwrap();
    let loaded = load(&scratch.0).unwrap();
    assert_eq!(loaded.name_template, "");
    let record = &loaded.records[0];
    assert_eq!(record.staging, None);
    assert_eq!(record.stem, None);
    assert_eq!(record.wait_minutes, None);
    assert_eq!(record.downloader, "curl");
    assert!(record.keep_fragments);
    save(&scratch.0, &loaded).unwrap();
    assert_eq!(load(&scratch.0).unwrap(), loaded);
}

#[test]
fn rejects_invalid_browser_preferences_without_replacing_snapshot() {
    let scratch = Scratch::new();
    save(&scratch.0, &session()).unwrap();
    let before = fs::read(scratch.0.join("session")).unwrap();
    for (timeout, port) in [(0, 9222), (121, 9222), (10, 80), (10, 0)] {
        let mut data = session();
        data.browser_timeout = timeout;
        data.browser_port = port;
        assert!(save(&scratch.0, &data).is_err());
        assert_eq!(fs::read(scratch.0.join("session")).unwrap(), before);
    }
}
