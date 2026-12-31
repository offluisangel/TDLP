use std::{
    fmt, fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::{
    Engine, LinkKind, Problem, ProblemKind, Transfer, download::is_fragment,
    download::{Attempt, AttemptResult, Progress, Request, STAGED_FILE, STAGING_FOLDER},
};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct JobId(u64);

impl JobId {
    pub fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

#[derive(Clone, Debug)]
pub enum JobState {
    Queued,
    Running,
    Paused,
    Finished { file: PathBuf },
    Failed { problem: Problem },
    Cancelled,
    Discarded,
}

impl JobState {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Running => "Downloading",
            Self::Paused => "Paused",
            Self::Finished { .. } => "Finished",
            Self::Failed { .. } => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Discarded => "Discarded",
        }
    }

    pub fn is_terminal(&self) -> bool {
        !matches!(self, Self::Queued | Self::Running | Self::Paused)
    }
}

pub struct Job {
    id: JobId,
    request: Request,
    engine: Engine,
    state: JobState,
    progress: Progress,
    transfer: Transfer,
    staging: Option<PathBuf>,
    attempt: Option<Attempt>,
    wait_deadline: Option<Instant>,
    retry_at: Option<Instant>,
    wait_problem: Option<Problem>,
    repair: bool,
}

impl Job {
    pub fn id(&self) -> JobId {
        self.id
    }

    pub fn request(&self) -> &Request {
        &self.request
    }

    pub fn state(&self) -> &JobState {
        &self.state
    }

    pub fn progress(&self) -> Progress {
        self.progress
    }

    pub fn transfer(&self) -> Transfer {
        self.transfer
    }

    pub fn resumable(&self) -> bool {
        matches!(self.state, JobState::Failed { .. } | JobState::Cancelled)
            && self.request.link().kind() == LinkKind::Vod
            && !self.request.link().is_live()
            && self.staging.as_deref().is_some_and(has_partials)
    }

    pub fn can_retry(&self) -> bool {
        matches!(
            self.state,
            JobState::Failed { .. } | JobState::Cancelled | JobState::Discarded
        )
    }

    pub fn staging(&self) -> Option<&Path> {
        self.staging.as_deref()
    }

    pub fn retrying(&self) -> bool {
        self.retry_at.is_some() && matches!(self.state, JobState::Queued)
    }
}

pub struct Queue {
    engine: Engine,
    jobs: Vec<Job>,
    active: Option<JobId>,
    next_id: u64,
}

impl Queue {
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            jobs: Vec::new(),
            active: None,
            next_id: 1,
        }
    }

    pub fn set_engine(&mut self, engine: Engine) {
        self.engine = engine;
    }

    pub fn enqueue(&mut self, request: Request) -> Result<JobId, Problem> {
        request.validate()?;
        let id = self.register(request, None);
        Ok(id)
    }

    pub fn enqueue_resuming(&mut self, request: Request, name: &str) -> Result<JobId, Problem> {
        request.validate()?;
        if request.link().kind() != LinkKind::Vod || request.link().is_live() {
            return Err(resume_problem("Only VOD fragment downloads can be resumed."));
        }
        if !valid_staging_name(name) {
            return Err(resume_problem("The saved download folder name is invalid."));
        }
        let root = request.destination().join(STAGING_FOLDER);
        check_directory(&root)?;
        let staging = root.join(name);
        check_directory(&staging)?;
        let marker = staging.join(RESUME_FILE);
        let info = fs::symlink_metadata(&marker).map_err(|_| resume_problem("Saved fragments have no identity marker."))?;
        let expected = resume_key(&request);
        if info.is_file() && is_direct_entry(&info) && info.len() <= 4096 {
            let mut stored = String::new();
            let read = fs::File::open(&marker).and_then(|file| file.take(4097).read_to_string(&mut stored));
            if read.is_ok() && stored.len() <= 4096
                && matches_resume_key(&expected, &stored) && has_partials(&staging)
            {
                if stored != expected {
                    replace_resume_key(&staging, &expected)
                        .map_err(|_| resume_problem("Could not sanitize the saved download marker."))?;
                }
                return Ok(self.register(request, Some(staging)));
            }
        }
        Err(resume_problem("Saved fragments do not match this download."))
    }

    fn register(&mut self, request: Request, staging: Option<PathBuf>) -> JobId {
        let id = JobId(self.next_id);
        self.next_id += 1;
        self.jobs.push(Job {
            id,
            request,
            engine: self.engine.clone(),
            state: JobState::Queued,
            progress: Progress::Indeterminate,
            transfer: Transfer::default(),
            staging,
            attempt: None,
            wait_deadline: None,
            retry_at: None,
            wait_problem: None,
            repair: false,
        });
        id
    }

    pub fn tick(&mut self) {
        self.poll_active();
        if self.active.is_none() {
            self.start_next();
        }
    }

    pub fn jobs(&self) -> impl Iterator<Item = &Job> {
        self.jobs.iter()
    }

    pub fn job(&self, id: JobId) -> Option<&Job> {
        self.jobs.iter().find(|job| job.id == id)
    }

    pub fn active(&self) -> Option<JobId> {
        self.active
    }

    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    pub fn needs_confirmation(&self) -> bool {
        self.active.is_some()
            || self
                .jobs
                .iter()
                .any(|job| matches!(job.state, JobState::Queued))
    }

    pub fn is_idle(&self) -> bool {
        !self.needs_confirmation()
    }

    pub fn pause(&mut self, id: JobId) -> bool {
        self.set_paused(id, true)
    }

    pub fn resume(&mut self, id: JobId) -> bool {
        self.set_paused(id, false)
    }

    fn set_paused(&mut self, id: JobId, paused: bool) -> bool {
        let Some(index) = self.position(id) else {
            return false;
        };
        let job = &mut self.jobs[index];
        if !matches!((&job.state, paused), (JobState::Running, true) | (JobState::Paused, false)) {
            return false;
        }
        let Some(attempt) = job.attempt.as_mut() else {
            return false;
        };
        if !attempt.set_paused(paused) {
            return false;
        }
        job.transfer = attempt.transfer(false);
        job.state = if paused { JobState::Paused } else { JobState::Running };
        true
    }

    pub fn cancel(&mut self, id: JobId) -> bool {
        let Some(index) = self.position(id) else {
            return false;
        };
        match self.jobs[index].state {
            JobState::Running | JobState::Paused => {
                if let Some(attempt) = self.jobs[index].attempt.as_mut() {
                    attempt.cancel();
                }
                true
            }
            JobState::Queued => {
                self.jobs[index].state = JobState::Cancelled;
                self.jobs[index].retry_at = None;
                self.jobs[index].wait_deadline = None;
                true
            }
            _ => false,
        }
    }

    pub fn repair(&mut self, id: JobId) -> bool {
        let Some(index) = self.position(id) else { return false; };
        if !self.jobs[index].resumable() { return false; }
        let mut job = self.jobs.remove(index);
        job.state = JobState::Queued;
        job.progress = Progress::Indeterminate;
        job.transfer = Transfer::default();
        job.repair = true;
        self.jobs.push(job);
        true
    }

    pub fn retry(&mut self, id: JobId) -> bool {
        let Some(index) = self.position(id) else {
            return false;
        };
        if !self.jobs[index].can_retry() {
            return false;
        }
        let mut job = self.jobs.remove(index);
        job.state = JobState::Queued;
        job.progress = Progress::Indeterminate;
        job.transfer = Transfer::default();
        job.retry_at = None;
        job.wait_deadline = None;
        job.wait_problem = None;
        job.repair = false;
        self.jobs.push(job);
        true
    }

    pub fn discard(&mut self, id: JobId) -> io::Result<()> {
        let Some(index) = self.position(id) else {
            return Ok(());
        };
        if matches!(self.jobs[index].state, JobState::Running | JobState::Paused) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Stop the download before discarding its partial files.",
            ));
        }
        let job = &mut self.jobs[index];
        if let Some(staging) = job.staging.take() {
            if staging.exists() {
                fs::remove_dir_all(&staging)?;
            }
            let _ = fs::remove_dir(job.request.destination().join(STAGING_FOLDER));
        }
        job.state = JobState::Discarded;
        job.progress = Progress::Indeterminate;
        job.transfer = Transfer::default();
        job.retry_at = None;
        job.wait_deadline = None;
        job.wait_problem = None;
        job.repair = false;
        Ok(())
    }

    pub fn clear_terminal(&mut self) {
        self.jobs.retain(|job| !job.state.is_terminal());
    }

    pub fn shutdown(&mut self) {
        if let Some(id) = self.active {
            self.cancel(id);
        }
        self.jobs
            .retain(|job| !matches!(job.state, JobState::Queued));
    }

    fn position(&self, id: JobId) -> Option<usize> {
        self.jobs.iter().position(|job| job.id == id)
    }

    fn poll_active(&mut self) {
        let Some(id) = self.active else {
            return;
        };
        let Some(index) = self.position(id) else {
            self.active = None;
            return;
        };
        let outcome = {
            let job = &mut self.jobs[index];
            match job.attempt.as_mut() {
                Some(attempt) => {
                    let outcome = attempt.poll();
                    job.progress = attempt.progress();
                    job.transfer = attempt.transfer(outcome.is_none() && matches!(job.state, JobState::Running));
                    outcome
                }
                None => None,
            }
        };
        let Some(outcome) = outcome else {
            return;
        };
        let job = &mut self.jobs[index];
        job.attempt = None;
        self.active = None;
        match outcome {
            AttemptResult::Finished { file } => {
                job.transfer.bytes = fs::metadata(&file).ok().map(|file| file.len());
                job.state = JobState::Finished { file };
            }
            AttemptResult::Failed(problem) => {
                match wait_retry(job, problem, Instant::now()) {
                    Ok(()) => return,
                    Err(problem) => job.state = JobState::Failed { problem },
                }
            }
            AttemptResult::Cancelled => {
                job.state = JobState::Cancelled;
            }
        }
    }

    fn start_next(&mut self) {
        self.start_next_at(Instant::now());
    }

    fn start_next_at(&mut self, now: Instant) {
        let Some(index) = self
            .jobs
            .iter()
            .position(|job| matches!(job.state, JobState::Queued) && job.retry_at.is_none_or(|at| at <= now))
        else {
            return;
        };
        let id = self.jobs[index].id;
        let request = self.jobs[index].request.clone();
        let engine = self.jobs[index].engine.clone();
        let staging = self.jobs[index].staging.clone();
        let repair = self.jobs[index].repair;
        let prepared = match staging {
            // A channel URL can resolve to another broadcast on every launch.
            // Keep old data under the new job folder for explicit discard, but
            // never place any of its fragments in the engine's working set.
            Some(path) if request.link().is_live() => create_staging(&request, id).and_then(|fresh| {
                if path != fresh && path.try_exists().map_err(|error| staging_problem(&error))? {
                    fs::rename(path, fresh.join("previous"))
                        .map_err(|error| staging_problem(&error))?;
                }
                Ok(fresh)
            }),
            Some(path) => fs::create_dir_all(&path)
                .and_then(|()| preserve_unverified_output(&path))
                .map(|()| path)
                .map_err(|error| staging_problem(&error)),
            None => create_staging(&request, id),
        };
        let prepared = prepared.and_then(|staging| {
            self.jobs[index].staging = Some(staging.clone());
            Attempt::spawn(&engine, &request, staging, repair)
        });
        match prepared {
            Ok(attempt) => {
                let job = &mut self.jobs[index];
                job.progress = Progress::Indeterminate;
                job.retry_at = None;
                job.repair = false;
                job.state = JobState::Running;
                job.attempt = Some(attempt);
                self.active = Some(id);
            }
            Err(problem) => {
                self.jobs[index].state = JobState::Failed { problem };
            }
        }
    }
}

fn wait_retry(job: &mut Job, problem: Problem, now: Instant) -> Result<(), Problem> {
    let Some(minutes) = job.request.wait_minutes().filter(|_|
        job.request.link().is_live() && problem.kind == ProblemKind::Download
    ) else {
        job.retry_at = None;
        return Err(problem);
    };
    let deadline = *job.wait_deadline.get_or_insert_with(|| now + Duration::from_secs(u64::from(minutes) * 60));
    if now >= deadline {
        job.retry_at = None;
        job.wait_problem = None;
        return Err(Problem::new(
            ProblemKind::Download,
            format!("Stopped waiting for the channel after {minutes} minutes. Last attempt: {}", job.wait_problem.as_ref().map_or(problem.detail.as_str(), |p| p.detail.as_str())),
        ));
    }
    job.state = JobState::Queued;
    job.progress = Progress::Indeterminate;
    job.transfer = Transfer::default();
    job.retry_at = Some(now + Duration::from_secs(10));
    job.wait_problem = Some(problem);
    Ok(())
}

fn staging_problem(error: &io::Error) -> Problem {
    Problem::new(
        ProblemKind::Download,
        format!("Could not prepare the download folder: {error}"),
    )
}

const RESUME_FILE: &str = ".tdlp-resume";

fn resume_problem(detail: &str) -> Problem {
    Problem::new(ProblemKind::Download, detail)
}

fn valid_staging_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn check_directory(path: &Path) -> Result<(), Problem> {
    let info = fs::symlink_metadata(path).map_err(|_| resume_problem("The saved download folder is unavailable."))?;
    if info.is_dir() && is_direct_entry(&info) {
        Ok(())
    } else {
        Err(resume_problem("The saved download folder is not a safe directory."))
    }
}

fn is_direct_entry(info: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    !info.file_type().is_symlink()
}

fn audio_policy_name(policy: crate::download::AudioPolicy) -> &'static str {
    use crate::download::AudioPolicy;
    match policy {
        AudioPolicy::Auto => "auto", AudioPolicy::Quality => "quality", AudioPolicy::Any => "any",
        AudioPolicy::SameFormat => "same_format", AudioPolicy::Off => "off",
    }
}

fn resume_key(request: &Request) -> String {
    format!(
        "v1\n{}\n{}\n{}\n{}",
        request.link().public_url(),
        request.format().unwrap_or("best"),
        request.section().map(|s| s.engine_arg()).unwrap_or_default(),
        audio_policy_name(request.audio_policy()),
    )
}

fn matches_resume_key(expected: &str, marker: &str) -> bool {
    let Some((link, options)) = marker.strip_prefix("v1\n").and_then(|fields| fields.split_once('\n'))
    else {
        return false;
    };
    let Ok(link) = crate::Link::parse(link) else { return false };
    // Normalize legacy keys on read. Do not require previously persisted query
    // credentials to match, and still compare every non-URL option exactly.
    format!("v1\n{}\n{options}", link.public_url()) == expected
}

fn replace_resume_key(staging: &Path, sanitized: &str) -> io::Result<()> {
    for index in 0..64 {
        let temp = staging.join(format!(".tdlp-resume-{}-{index}", std::process::id()));
        let mut file = match fs::OpenOptions::new().write(true).create_new(true).open(&temp) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            other => other?,
        };
        let result = file.write_all(sanitized.as_bytes()).and_then(|()| file.sync_all());
        drop(file);
        let result = result.and_then(|()| fs::rename(&temp, staging.join(RESUME_FILE)));
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        return result;
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "Resume marker temporary files busy."))
}

fn create_staging(request: &Request, id: JobId) -> Result<PathBuf, Problem> {
    let root = request.destination().join(STAGING_FOLDER);
    fs::create_dir_all(&root).map_err(|error| staging_problem(&error))?;
    #[cfg(windows)]
    check_directory(&root)?;
    let stem = request.stem();
    for index in 0..1000u32 {
        let name = if index == 0 {
            format!("{stem}-{id}")
        } else {
            format!("{stem}-{id}-{index}")
        };
        let candidate = root.join(name);
        match fs::create_dir(&candidate) {
            Ok(()) => {
                if let Err(error) = fs::write(candidate.join(RESUME_FILE), resume_key(request)) {
                    let _ = fs::remove_dir_all(&candidate);
                    return Err(staging_problem(&error));
                }
                return Ok(candidate);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(staging_problem(&error)),
        }
    }
    Err(Problem::new(
        ProblemKind::Download,
        "Could not find an unused staging folder in the destination.",
    ))
}

fn preserve_unverified_output(staging: &Path) -> io::Result<()> {
    let output = staging.join(STAGED_FILE);
    match fs::symlink_metadata(&output) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    for index in 1..=1000 {
        let retained = staging.join(format!("incomplete-{index}"));
        match fs::create_dir(&retained) {
            Ok(()) => return fs::rename(&output, retained.join(STAGED_FILE)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "No unused name for the incomplete output.",
    ))
}

fn has_partials(staging: &Path) -> bool {
    fs::read_dir(staging).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_file())
                && entry.file_name().to_str().is_some_and(is_fragment)
        })
    })
}

#[cfg(test)]
mod wait_tests {
    use super::*;
    use crate::Link;

    fn queued(minutes: u32) -> (Queue, usize) {
        let mut queue = Queue::new(Engine::new("/definitely/missing/engine"));
        let link = Link::parse("https://www.twitch.tv/examplechannel").unwrap();
        let id = queue.enqueue(Request::new(link, std::env::temp_dir()).with_wait_minutes(Some(minutes))).unwrap();
        let index = queue.position(id).unwrap();
        (queue, index)
    }

    fn problem(detail: &str) -> Problem {
        Problem::new(ProblemKind::Download, detail)
    }

    #[test]
    fn channel_failure_waits_ten_seconds_and_does_not_block_other_jobs() {
        let (mut queue, index) = queued(2);
        let now = Instant::now();
        assert_eq!(wait_retry(&mut queue.jobs[index], problem("offline"), now), Ok(()));
        assert!(queue.jobs[index].retrying());
        assert_eq!(queue.jobs[index].retry_at, Some(now + Duration::from_secs(10)));
        let other = queue.enqueue(Request::new(Link::parse("https://clips.twitch.tv/Other").unwrap(), std::env::temp_dir())).unwrap();
        queue.start_next_at(now + Duration::from_secs(9));
        assert!(matches!(queue.jobs[index].state, JobState::Queued));
        assert!(queue.jobs[index].retrying());
        assert!(matches!(queue.job(other).unwrap().state(), JobState::Failed { .. }), "another ready job runs while the channel waits");
        queue.start_next_at(now + Duration::from_secs(10));
        assert!(matches!(queue.jobs[index].state, JobState::Failed { .. }));
    }

    #[test]
    fn wait_window_expires_and_cancel_stops_pending_retry() {
        let (mut queue, index) = queued(2);
        let now = Instant::now();
        assert_eq!(wait_retry(&mut queue.jobs[index], problem("offline"), now), Ok(()));
        let error = wait_retry(&mut queue.jobs[index], problem("still offline"), now + Duration::from_secs(120)).unwrap_err();
        assert!(error.detail.contains("after 2 minutes"), "{}", error.detail);
        assert!(error.detail.contains("still offline"));
        assert!(!queue.jobs[index].retrying());

        let (mut queue, _) = queued(2);
        let id = queue.jobs[0].id();
        assert!(wait_retry(&mut queue.jobs[0], problem("offline"), now).is_ok());
        assert!(queue.cancel(id));
        assert!(!queue.jobs[0].retrying());
        assert!(matches!(queue.jobs[0].state, JobState::Cancelled));
    }
}
