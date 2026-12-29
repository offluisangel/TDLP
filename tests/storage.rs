#[path = "../src/app/storage.rs"]
pub mod storage;

use std::{fs, io, os::unix::fs::PermissionsExt, path::PathBuf};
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
    assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o077, 0);
    let path = dir.join("session");
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    let previous = dir.join("previous");
    fs::hard_link(&path, &previous).unwrap();
    let before = fs::read(&previous).unwrap();
    save(&dir, &Session::default()).unwrap();
    assert_eq!(load(&dir).unwrap(), Session::default());
    assert_eq!(fs::read(previous).unwrap(), before);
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
    let other = scratch.0.join("other");
    fs::rename(&path, &other).unwrap();
    fs::write(&other, &bytes).unwrap();
    std::os::unix::fs::symlink(&other, &path).unwrap();
    assert!(load(&scratch.0).is_err());
    assert_eq!(fs::read(&other).unwrap(), bytes);
}
