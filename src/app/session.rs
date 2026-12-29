//! Persist job descriptions, never handles to old processes or staging directories.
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
        let mut req = Request::new(link, &self.destination)
            .with_rate_limit(self.rate)
            .with_format((!self.format.is_empty()).then(|| self.format.clone()));
        match (&self.start, &self.end) {
            (Some(a), Some(b)) if req.link().kind() == LinkKind::Vod => {
                req = req.with_section(Section::parse(a, b).ok()?)
            }
            (None, None) => (),
            _ => return None,
        }
        Some(req)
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
        let mut child = std::process::Command::new("gio")
            .arg("open")
            .arg(path)
            .spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

impl<T: Transport> App<T> {
    pub fn with_session(mut self, dir: Option<PathBuf>) -> Self {
        if let Some(dir) = dir {
            match storage::load(&dir) {
                Ok(saved) => {
                    if Path::new(&saved.destination).is_absolute() {
                        self.destination = saved.destination.clone();
                    }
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
        if request.link().kind() == LinkKind::Vod && !self.ffmpeg_ready() {
            self.notice = Some("FFmpeg is required for VODs.".into());
            return;
        }
        self.restoring = Some(index);
        self.pending_enqueues += 1;
        self.transport.send(Command::Enqueue { request });
    }

    pub(super) fn checkpoint(&mut self) {
        let Some(dir) = &self.session_dir else { return };
        if self.is_closing() {
            return;
        }
        if let Ok(dest) = std::path::absolute(self.destination.trim())
            && !self.destination.trim().is_empty()
        {
            self.saved.destination = dest.to_string_lossy().into_owned();
        }
        let mut snapshot = self.saved.clone();
        for job in &self.jobs {
            if !job.state.is_terminal() {
                snapshot.records.push(job.into());
            }
        }
        if self.last_snapshot.as_ref() == Some(&snapshot) {
            return;
        }
        match storage::save(dir, &snapshot) {
            Ok(()) => self.last_snapshot = Some(snapshot),
            Err(e) => self.notice = Some(format!("Could not save downloads: {e}")),
        }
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
