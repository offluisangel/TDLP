use std::{fs, io, path::PathBuf};
use twitch_dlp_ui::{Engine, JobState, Link, Queue, Request};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        for index in 0..1000 {
            let path = std::env::temp_dir().join(format!("tdlp-resume-{}-{index}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("{error}"),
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

#[test]
fn stages_only_public_identity_and_resumes_with_a_fresh_link() {
    let scratch = Scratch::new();
    let engine = Engine::new(scratch.0.join("not-an-engine"));
    let mut original = Queue::new(engine.clone());
    let with_token = Link::parse("https://player.twitch.tv/?token=secret&video=v123#secret").unwrap();
    let id = original.enqueue(Request::new(with_token, &scratch.0)).unwrap();
    original.tick();
    let job = original.job(id).unwrap();
    assert!(matches!(job.state(), JobState::Failed { .. }));
    let folder = job.staging().unwrap();
    let marker_path = folder.join(".tdlp-resume");
    assert_eq!(fs::read_to_string(&marker_path).unwrap(), "v1\nhttps://player.twitch.tv/?video=v123\nbest\n\nauto");
    fs::write(folder.join("download.mp4.part-Frag1"), b"fixture").unwrap();
    let name = folder.file_name().unwrap().to_str().unwrap();
    let matching = Request::new(Link::parse("https://player.twitch.tv/?video=v123&token=new").unwrap(), &scratch.0);
    let mismatched = Request::new(Link::parse("https://player.twitch.tv/?video=v124").unwrap(), &scratch.0);

    let mut restored = Queue::new(engine);
    assert_eq!(restored.enqueue_resuming(mismatched, name).unwrap_err().detail, "Saved fragments do not match this download.");
    assert!(restored.is_empty());
    let restored_id = restored.enqueue_resuming(matching.clone(), name).unwrap();
    assert_eq!(restored.job(restored_id).unwrap().staging(), Some(folder));

    // A marker from the Linux release might contain an old token. Do not require
    // the token to match or make previously resumable fragments unusable.
    fs::write(&marker_path, "v1\nhttps://player.twitch.tv/?video=v123&token=legacy\nbest\n\nauto").unwrap();
    assert!(restored.enqueue_resuming(matching, name).is_ok());
    assert_eq!(fs::read_to_string(marker_path).unwrap(), "v1\nhttps://player.twitch.tv/?video=v123\nbest\n\nauto");
}

#[cfg(windows)]
#[test]
fn rejects_a_staging_junction_without_writing_to_its_target() {
    let scratch = Scratch::new();
    let destination = scratch.0.join("destination");
    let target = scratch.0.join("junction-target");
    fs::create_dir(&destination).unwrap();
    fs::create_dir(&target).unwrap();
    let staging = destination.join(".twitch-dlp-ui");
    let result = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:TDLP_TEST_LINK -Target $env:TDLP_TEST_TARGET | Out-Null"])
        .env("TDLP_TEST_LINK", &staging)
        .env("TDLP_TEST_TARGET", &target)
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    assert!(result.stdout.is_empty());

    let mut queue = Queue::new(Engine::new(scratch.0.join("not-an-engine")));
    let link = Link::parse("https://www.twitch.tv/videos/123").unwrap();
    let id = queue.enqueue(Request::new(link, &destination)).unwrap();
    queue.tick();
    let job = queue.job(id).unwrap();
    let empty = fs::read_dir(&target).unwrap().next().is_none();
    fs::remove_dir(staging).unwrap();
    assert!(matches!(job.state(), JobState::Failed { .. }));
    assert!(job.staging().is_none());
    assert!(empty);
}
