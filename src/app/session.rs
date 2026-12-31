use super::*;
use crate::app::storage::{self, Record};
use std::path::{Path, PathBuf};

fn clock(s: u32) -> String {
    if s == Section::OPEN_END {
        return "inf".into();
    }
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

impl From<&JobView> for Record {
    fn from(job: &JobView) -> Self {
        Self {
            link: job.link.clone(),
            format: job.format.clone().unwrap_or_default(),
            start: job.section.map(|(a, _)| clock(a)),
            end: job.section.map(|(_, b)| clock(b)),
            rate: job.rate,
            destination: job.destination.clone(),
            state: if job.state.is_terminal() {
                job.state.label()
            } else {
                "Pending"
            }
            .into(),
            file: match &job.state {
                JobState::Finished { file } => Some(file.to_string_lossy().into_owned()),
                _ => None,
            },
            live_minutes: job.live_minutes,
            downloader: match job.downloader {
                Downloader::Fetch => "fetch",
                Downloader::Curl => "curl",
                Downloader::Aria2c => "aria2c",
            }
            .into(),
            audio_policy: match job.audio_policy {
                AudioPolicy::Auto => "auto",
                AudioPolicy::Quality => "quality",
                AudioPolicy::Any => "any",
                AudioPolicy::SameFormat => "same_format",
                AudioPolicy::Off => "off",
            }
            .into(),
            keep_fragments: job.keep_fragments,
            staging: job.staging_name.clone(),
            stem: job.filename.clone(),
            wait_minutes: job.wait_minutes,
        }
    }
}

impl Record {
    fn request(&self) -> Option<Request> {
        if self.state != "Pending"
            || !Path::new(&self.destination).is_absolute()
            || self.rate == Some(0)
        {
            return None;
        }
        let link = Link::parse(&self.link).ok()?;
        let downloader = match self.downloader.as_str() {
            "" | "fetch" => Downloader::Fetch,
            "curl" => Downloader::Curl,
            "aria2c" => Downloader::Aria2c,
            _ => return None,
        };
        let audio = match self.audio_policy.as_str() {
            "" | "auto" => AudioPolicy::Auto,
            "quality" => AudioPolicy::Quality,
            "any" => AudioPolicy::Any,
            "same_format" => AudioPolicy::SameFormat,
            "off" => AudioPolicy::Off,
            _ => return None,
        };
        if link.kind() == LinkKind::Clip && (self.keep_fragments || audio != AudioPolicy::Auto) {
            return None;
        }
        let mut req = Request::new(link, &self.destination)
            .with_downloader(downloader)
            .with_audio_policy(audio)
            .with_keep_fragments(self.keep_fragments)
            .with_rate_limit(self.rate)
            .with_filename(self.stem.clone())
            .with_wait_minutes(self.wait_minutes)
            .with_format((!self.format.is_empty()).then(|| self.format.clone()));
        match (&self.start, &self.end) {
            (Some(a), Some(b)) if req.link().kind() == LinkKind::Vod => {
                req = req.with_section(Section::parse(a, b).ok()?)
            }
            (None, None) => (),
            _ => return None,
        }
        if let Some(minutes) = self.live_minutes {
            if !req.link().is_live()
                || req.section().is_some()
                || self.rate.is_some()
                || downloader != Downloader::Fetch
                || audio != AudioPolicy::Auto
                || self.keep_fragments
            {
                return None;
            }
            Section::from_minutes("", minutes).ok()?;
            req = req.with_live_from_now(minutes);
        }
        Some(req)
    }

    pub fn can_resume(&self) -> bool {
        self.state == "Pending" && self.staging.is_some()
            && Link::parse(&self.link).is_ok_and(|link| link.kind() == LinkKind::Vod && !link.is_live())
    }

    pub fn open_video(&self) -> std::io::Result<()> {
        let path = PathBuf::from(self.file.as_deref().unwrap_or_default());
        if self.state != "Finished"
            || !path.is_absolute()
            || !path.symlink_metadata()?.is_file()
            || path.parent() != Some(Path::new(&self.destination))
            || !matches!(
                path.extension().and_then(|e| e.to_str()),
                Some("mp4" | "mkv" | "ts" | "webm" | "mov")
            )
        {
            return Err(std::io::Error::other("Not a downloaded video"));
        }
        open_downloaded_video(&path)
    }
}

#[cfg(unix)]
fn open_downloaded_video(path: &Path) -> std::io::Result<()> {
    let mut child = std::process::Command::new("gio")
        .arg("open")
        .arg(path)
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(windows)]
fn open_downloaded_video(path: &Path) -> std::io::Result<()> {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr::null};

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            window: *mut c_void,
            verb: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> *mut c_void;
    }

    let file: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let verb = [b'o' as u16, b'p' as u16, b'e' as u16, b'n' as u16, 0];
    const SW_SHOWNORMAL: i32 = 1;
    // SAFETY: File and verb are NUL-terminated for the call, and all other pointers are optional.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if result <= 32 {
        return Err(std::io::Error::other(format!("Could not open video (Windows shell error {result})")));
    }
    Ok(())
}

impl<T: Transport> App<T> {
    pub fn with_session(mut self, dir: Option<PathBuf>) -> Self {
        if let Some(dir) = dir {
            match storage::load(&dir) {
                Ok(saved) => {
                    if Path::new(&saved.destination).is_absolute() {
                        self.destination = saved.destination.clone();
                    }
                    if !saved.name_template.is_empty() { self.name_template = saved.name_template.clone(); }
                    self.settings.browser.headless = saved.browser_headless;
                    self.settings.browser.executable = saved.browser_executable.clone();
                    self.settings.browser.timeout_seconds = saved.browser_timeout.to_string();
                    self.settings.browser.port = saved.browser_port.to_string();
                    self.saved = saved;
                    self.session_dir = Some(dir);
                }
                Err(e) => self.notice = Some(format!("Could not load saved downloads: {e}")),
            }
        }
        self
    }

    pub fn restore_job(&mut self, index: usize) {
        if !self.can_lookup() || self.pending_enqueues != 0 || self.restoring.is_some() {
            return;
        }
        let Some(request) = self.saved.records.get(index).and_then(Record::request) else {
            self.notice = Some("Invalid saved download.".into());
            return;
        };
        if request.live_from_now().is_none()
            && request.link().kind() == LinkKind::Vod
            && !self.ffmpeg_ready()
        {
            self.notice = Some("FFmpeg is required for VODs.".into());
            return;
        }
        self.restoring = Some(index);
        self.pending_enqueues += 1;
        if let Some(staging) = self.saved.records[index].staging.clone().filter(|_| self.saved.records[index].can_resume()) {
            self.transport.send(Command::ResumeRequest { request, staging });
        } else {
            self.transport.send(Command::Enqueue { request });
        }
    }

    pub fn can_clear_history(&self) -> bool {
        self.restoring.is_none() && !self.is_closing()
    }

    pub fn clear_history(&mut self) {
        if !self.can_clear_history() {
            return;
        }
        let mut cleared = self.saved.clone();
        cleared.records.retain(|record| record.state != "Finished");
        if cleared.records.len() == self.saved.records.len() {
            return;
        }
        if self.save_snapshot(cleared.clone()) {
            self.saved = cleared;
            self.notice = None;
        }
    }

    pub(super) fn checkpoint(&mut self) {
        if self.session_dir.is_none() {
            return;
        }
        self.saved.name_template = self.name_template.clone();
        self.saved.browser_headless = self.settings.browser.headless;
        self.saved.browser_executable = self.settings.browser.executable.clone();
        self.saved.browser_timeout = self.settings.browser.timeout().unwrap_or(10);
        self.saved.browser_port = self.settings.browser.port_number().unwrap_or(9222);
        if let Ok(dest) = std::path::absolute(self.destination.trim())
            && !self.destination.trim().is_empty()
        {
            self.saved.destination = dest.to_string_lossy().into_owned();
        }
        self.save_snapshot(self.saved.clone());
    }

    fn save_snapshot(&mut self, mut snapshot: Session) -> bool {
        let Some(dir) = &self.session_dir else {
            return true;
        };
        for job in &self.jobs {
            if !job.state.is_terminal() {
                snapshot.records.push(job.into());
            }
        }
        if self.last_snapshot.as_ref() == Some(&snapshot) {
            return true;
        }
        if let Err(e) = storage::save(dir, &snapshot) {
            self.last_snapshot = None;
            self.notice = Some(format!("Could not save downloads: {e}"));
            return false;
        }
        self.last_snapshot = Some(snapshot);
        true
    }

    pub(super) fn remember_finished(&mut self) {
        if self.session_dir.is_none() || self.is_closing() {
            return;
        }
        for job in &self.jobs {
            if matches!(job.state, JobState::Finished { .. }) && self.remembered.insert(job.id) {
                self.saved.records.push(job.into());
            }
        }
    }
}
