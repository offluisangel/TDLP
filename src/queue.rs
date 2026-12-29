//! In-memory serial queue: one download at a time, no persistence.
//!
//! The window owns the loop: it calls [`Queue::tick`] whenever it repaints, and
//! `tick` never waits for the engine. Each job keeps its own app-owned staging
//! folder inside the chosen destination so a retry can continue from the
//! fragments that are already there.

use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::{
    Engine, LinkKind, Problem, ProblemKind, Transfer, download::is_fragment,
    download::{Attempt, AttemptResult, Progress, Request, STAGED_FILE, STAGING_FOLDER},
};

/// Identifier of a queued job for this session.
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

/// Everything the window needs to render one job.
#[derive(Clone, Debug)]
pub enum JobState {
    /// Waiting for the active download to finish or for the queue to start it.
    Queued,
    /// The engine is running for this job.
    Running,
    /// The engine group is suspended but still owns the active slot.
    Paused,
    /// The engine finished and the file was published in the destination.
    Finished { file: PathBuf },
    /// The engine failed; partial files are kept for a retry.
    Failed { problem: Problem },
    /// The user stopped this job; partial files are kept.
    Cancelled,
    /// The app-owned partial files were discarded on purpose.
    Discarded,
}

impl JobState {
    /// Short label for the window.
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

    /// Whether the job no longer occupies the queue.
    pub fn is_terminal(&self) -> bool {
        !matches!(self, Self::Queued | Self::Running | Self::Paused)
    }
}

/// One VOD or clip download in the queue.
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

    /// Whether the engine can continue from this job's partial files.
    ///
    /// Clips always restart, and a VOD is only resumable while the staging
    /// folder still holds what the engine wrote before it stopped.
    pub fn resumable(&self) -> bool {
        matches!(self.state, JobState::Failed { .. } | JobState::Cancelled)
            && self.request.link().kind() == LinkKind::Vod
            && !self.request.link().is_live()
            && self.staging.as_deref().is_some_and(has_partials)
    }

    /// Whether a retry can be requested at all.
    pub fn can_retry(&self) -> bool {
        matches!(
            self.state,
            JobState::Failed { .. } | JobState::Cancelled | JobState::Discarded
        )
    }

    /// App-owned folder holding this job's partial files, once it has started.
    pub fn staging(&self) -> Option<&Path> {
        self.staging.as_deref()
    }

    /// True while a channel job waits for its next automatic attempt.
    pub fn retrying(&self) -> bool {
        self.retry_at.is_some() && matches!(self.state, JobState::Queued)
    }
}

/// Serial, in-memory queue driven by [`Queue::tick`].
///
/// Dropping the queue stops whatever is still running: the active attempt
/// signals its engine process group, so no download outlives the window.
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

    /// Selects the engine for newly enqueued jobs without changing work that
    /// was prepared or started with a previously verified engine.
    pub fn set_engine(&mut self, engine: Engine) {
        self.engine = engine;
    }

    /// Registers a job. A job never starts on its own, so a second download
    /// waits until the first one has finished.
    pub fn enqueue(&mut self, request: Request) -> Result<JobId, Problem> {
        request.validate()?;
        let id = self.register(request, None);
        Ok(id)
    }

    /// Adopts an existing app-owned staging folder for the same static VOD.
    /// The folder must live directly under `.twitch-dlp-ui`, carry the request
    /// fingerprint written when it was created, and still hold fragments.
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
        if info.is_file() && !info.file_type().is_symlink() && info.len() <= 4096 {
            if fs::read_to_string(&marker).ok().as_deref() == Some(resume_key(&request).as_str())
                && has_partials(&staging)
            {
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

    /// Advances the queue: reads available engine output and starts the next
    /// job once nothing is active.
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

    /// The job currently using the engine, if any.
    pub fn active(&self) -> Option<JobId> {
        self.active
    }

    /// Jobs still registered in this session.
    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// Whether closing the window needs a confirmation.
    pub fn needs_confirmation(&self) -> bool {
        self.active.is_some()
            || self
                .jobs
                .iter()
                .any(|job| matches!(job.state, JobState::Queued))
    }

    /// Whether nothing is running or waiting.
    pub fn is_idle(&self) -> bool {
        !self.needs_confirmation()
    }

    /// Suspend the entire process group without releasing its queue slot.
    pub fn pause(&mut self, id: JobId) -> bool {
        self.set_paused(id, true)
    }

    /// Continue the same engine, not a retry or a new playlist lookup.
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

    /// Requests a stop. A running job keeps its partial files and becomes
    /// [`JobState::Cancelled`] once the engine has exited.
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

    /// Reassemble existing verified VOD fragments without fetching any media.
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

    /// Reuse stable VOD fragments, but restart changing channel playlists.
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
        // A retry is a new queue entry, behind anything already waiting.
        self.jobs.push(job);
        true
    }

    /// Deletes the app-owned partial files of a job that is not running. Files
    /// already published in the destination are never touched.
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

    /// Forgets terminal records without changing active or queued jobs or
    /// touching any published files or staging directories.
    pub fn clear_terminal(&mut self) {
        self.jobs.retain(|job| !job.state.is_terminal());
    }

    /// Confirmed close: stops the active download, keeps its partial files and
    /// forgets every pending job.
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

/// Delay before another channel attempt. A failure either schedules a retry
/// within the configured window or reports a terminal problem.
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

/// Creates a fresh, isolated staging folder for one job inside the destination.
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
    if info.is_dir() && !info.file_type().is_symlink() {
        Ok(())
    } else {
        Err(resume_problem("The saved download folder is not a safe directory."))
    }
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
        request.link().as_str(),
        request.format().unwrap_or("best"),
        request.section().map(|s| s.engine_arg()).unwrap_or_default(),
        audio_policy_name(request.audio_policy()),
    )
}

fn create_staging(request: &Request, id: JobId) -> Result<PathBuf, Problem> {
    let root = request.destination().join(STAGING_FOLDER);
    fs::create_dir_all(&root).map_err(|error| staging_problem(&error))?;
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

/// Keep an output left by a failed or cancelled attempt, but never let the
/// engine mistake it for a completed file. VOD fragment paths stay unchanged.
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

/// Whether the staging folder still holds anything the engine wrote.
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
