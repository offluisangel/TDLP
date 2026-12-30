//! Every decision the window makes, without any window.
//!
//! Input becomes a [`Command`] for the background worker; what the worker
//! answers comes back as an [`Event`]. Keeping the state machine here means the
//! whole download flow is testable without a display, a real engine or threads.

#[path = "session.rs"]
mod session;
pub use super::service::Metadata;
use super::storage::Session;
use twitch_dlp_ui::{
    AudioPolicy, Downloader, Engine, Format, JobId, JobState, Link, LinkKind, Problem, ProblemKind, Progress, Request,
    Section, Transfer, filename_identifier, resolve_filename,
};

use super::{
    service::{Command, Event, JobView, Recovery},
    settings::EngineSettings,
};

/// Engine startup state, with dependencies reported separately.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EngineStatus {
    /// No check has finished yet; nothing is known about the executable.
    Verifying,
    /// The executable started and printed a version.
    Ready { version: String, ffmpeg: bool },
    /// The executable exists but did not start.
    Failed(Problem),
}

/// What the last lookup of the current link produced.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LookupState {
    Idle,
    Loading,
    /// The engine listed real formats for this link.
    Ready,
    /// Only the listing failed: the engine may still be asked for its own pick.
    ListingFailed(Problem),
    /// The engine says the media itself is not available.
    Unavailable(String),
    /// The engine did not start, which is not the media's fault.
    EngineFailed(Problem),
    /// The engine rejected the link.
    LinkFailed(Problem),
}

/// Streamlink's live-edge qualities, separate from the archive lookup.
#[derive(Debug, Default, Eq, PartialEq)]
pub enum LiveQualities {
    #[default]
    Idle,
    Loading,
    Ready(Vec<String>),
    Failed(Problem),
}

/// VOD extent. Clips are always complete.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Extent {
    Full,
    Range,
    Minutes,
    ToEnd,
}

/// Close flow: a request is only executed once the worker has stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloseState {
    Open,
    Confirming,
    Closing,
    Closed,
}

/// Sends work to the background and delivers what it produced.
pub trait Transport {
    fn send(&mut self, command: Command);
    fn drain(&mut self) -> Vec<Event>;
}

/// The whole window state plus the transport that executes its requests.
pub struct App<T: Transport = super::service::Service> {
    transport: T,
    pub settings: EngineSettings,
    pub engine: EngineStatus,
    pub link_text: String,
    link: Option<Link>,
    pub link_problem: Option<String>,
    pub lookup: LookupState,
    pub metadata: Option<Metadata>,
    pub formats: Vec<Format>,
    selected_format: Option<String>,
    best_available: bool,
    pub extent: Extent,
    pub start: String,
    pub end: String,
    pub minutes: String,
    live_now: bool,
    pub live_minutes: String,
    live_qualities: LiveQualities,
    live_quality: Option<String>,
    live_quality_generation: u64,
    pub downloader: Downloader,
    pub audio_policy: AudioPolicy,
    pub keep_fragments: bool,
    pub name_template: String,
    pub live_wait_minutes: String,
    pub rate_limit: String,
    pub section_problem: Option<String>,
    pub destination: String,
    pub ffmpeg_problem: Option<String>,
    pub recovered_node: Option<String>,
    pub recovery_blocked: bool,
    pub jobs: Vec<JobView>,
    pub active: Option<JobId>,
    pub transfer: Transfer,
    pub notice: Option<String>,
    pub close: CloseState,
    pub dependencies: super::dependencies::DependencyReport,
    pub saved: Session,
    session_dir: Option<std::path::PathBuf>,
    last_snapshot: Option<Session>,
    restoring: Option<usize>,
    remembered: std::collections::HashSet<JobId>,
    pending_enqueues: usize,
    generation: u64,
    verification: Option<EngineSettings>,
    verified: Option<Engine>,
    exit: bool,
}

impl<T: Transport> App<T> {
    /// Builds the window state and checks the configured engine immediately.
    pub fn new(transport: T, settings: EngineSettings) -> Self {
        let mut app = Self {
            transport,
            settings,
            engine: EngineStatus::Verifying,
            link_text: String::new(),
            link: None,
            link_problem: None,
            lookup: LookupState::Idle,
            metadata: None,
            formats: Vec::new(),
            selected_format: None,
            best_available: false,
            extent: Extent::Full,
            start: String::new(),
            end: String::new(),
            minutes: String::new(),
            live_now: false,
            live_minutes: "30".into(),
            live_qualities: LiveQualities::Idle,
            live_quality: None,
            live_quality_generation: 0,
            downloader: Downloader::Fetch,
            audio_policy: AudioPolicy::Auto,
            keep_fragments: false,
            name_template: "{id}".into(),
            live_wait_minutes: String::new(),
            rate_limit: String::new(),
            section_problem: None,
            destination: EngineSettings::default_destination(),
            ffmpeg_problem: None,
            recovered_node: None,
            recovery_blocked: false,
            jobs: Vec::new(),
            active: None,
            transfer: Transfer::default(),
            notice: None,
            close: CloseState::Open,
            dependencies: super::dependencies::report(),
            saved: Session::default(),
            session_dir: None,
            last_snapshot: None,
            restoring: None,
            remembered: Default::default(),
            pending_enqueues: 0,
            generation: 0,
            verification: None,
            verified: None,
            exit: false,
        };
        app.start_verification(app.settings.allows_startup_fallback());
        app
    }

    /// Exposed so the tests can inspect what the window asked the worker for.
    #[allow(dead_code)]
    pub fn transport(&self) -> &T {
        &self.transport
    }

    #[allow(dead_code)]
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// The link last consulted, once it parsed.
    pub fn link(&self) -> Option<&Link> {
        self.link.as_ref()
    }

    /// Manually checks the Settings fields as entered, without startup recovery.
    pub fn refresh_dependencies(&mut self) {
        self.dependencies = super::dependencies::report();
    }

    pub fn apply_local_engine(&mut self, path: std::path::PathBuf) {
        self.settings.executable = path.display().to_string();
        self.settings.node.clear();
        self.recovered_node = None;
        self.refresh_dependencies();
        self.verify_engine();
    }

    pub fn verify_engine(&mut self) {
        self.saved.executable = self.settings.executable.clone();
        self.saved.node = self.settings.node.clone();
        self.start_verification(false);
    }

    fn start_verification(&mut self, startup_fallback: bool) {
        if self.verification.is_some() || self.is_closing() {
            return;
        }
        self.verified = None;
        self.recovered_node = None;
        self.recovery_blocked = false;
        self.notice = None;
        self.invalidate_lookup();
        match self.settings.engine() {
            Some(engine) => {
                self.verification = Some(self.settings.clone());
                self.engine = EngineStatus::Verifying;
                self.ffmpeg_problem = None;
                self.transport.send(Command::Verify {
                    engine,
                    startup_fallback,
                });
            }
            None => {
                let detail = self
                    .settings
                    .node_problem()
                    .unwrap_or_else(|| "Escribe la ruta del ejecutable de twitch-dlp.".to_owned());
                self.engine = EngineStatus::Failed(Problem {
                    kind: ProblemKind::Engine,
                    detail,
                });
                self.ffmpeg_problem = None;
            }
        }
    }

    /// Edits the shared link field. Any answer on its way for the old link is
    /// discarded by the generation check.
    pub fn edit_link(&mut self, text: &str) {
        self.link_text = text.to_owned();
        self.live_now = false;
        self.minutes.clear();
        self.set_extent(Extent::Full);
        self.set_range("", "");
        self.link = None;
        self.invalidate_lookup();
    }

    fn invalidate_lookup(&mut self) {
        self.invalidate_live_qualities();
        self.metadata = None;
        self.generation = self.generation.wrapping_add(1);
        self.formats.clear();
        self.selected_format = None;
        self.best_available = false;
        self.lookup = LookupState::Idle;
        self.link_problem = None;
    }

    pub fn can_lookup(&self) -> bool {
        matches!(self.engine, EngineStatus::Ready { .. })
            && !matches!(self.close, CloseState::Closing | CloseState::Closed)
    }

    /// Asks the engine for the real formats of the current link.
    pub fn lookup(&mut self) {
        if !self.can_lookup() {
            return;
        }
        let Some(engine) = self.verified.clone() else {
            return;
        };
        self.invalidate_lookup();
        let link = match Link::parse(&self.link_text) {
            Ok(link) => link,
            Err(problem) => {
                self.link = None;
                self.link_problem = Some(problem.detail.clone());
                self.lookup = LookupState::LinkFailed(problem);
                return;
            }
        };
        self.section_problem = None;
        if link.kind() == LinkKind::Clip {
            self.extent = Extent::Full;
        }
        self.link = Some(link.clone());
        self.lookup = LookupState::Loading;
        self.transport.send(Command::Lookup {
            generation: self.generation,
            link,
            engine,
        });
        self.lookup_live_qualities();
    }

    pub fn recording_now(&self) -> bool {
        self.live_now && self.link.as_ref().is_some_and(Link::is_live)
    }

    pub fn set_live_now(&mut self, live_now: bool) {
        if self.live_now == live_now || !self.link.as_ref().is_some_and(Link::is_live) {
            return;
        }
        self.invalidate_live_qualities();
        self.live_now = live_now;
        self.notice = None;
        self.lookup_live_qualities();
    }

    fn invalidate_live_qualities(&mut self) {
        if self.live_qualities == LiveQualities::Loading {
            self.transport.send(Command::CancelLiveQualities);
        }
        self.live_quality_generation = self.live_quality_generation.wrapping_add(1);
        self.live_qualities = LiveQualities::Idle;
        self.live_quality = None;
    }

    fn lookup_live_qualities(&mut self) {
        if !self.recording_now() || !self.can_lookup() {
            return;
        }
        if let (Some(link), Some(engine)) = (self.link.clone(), self.verified.clone()) {
            self.live_qualities = LiveQualities::Loading;
            self.transport.send(Command::LookupLiveQualities {
                generation: self.live_quality_generation,
                link,
                engine,
            });
        }
    }

    pub fn live_qualities(&self) -> &LiveQualities {
        &self.live_qualities
    }

    pub fn live_quality(&self) -> Option<&str> {
        self.live_quality.as_deref()
    }

    pub fn select_live_quality(&mut self, name: Option<&str>) {
        if !self.recording_now() {
            return;
        }
        if name.is_none() || matches!(&self.live_qualities, LiveQualities::Ready(names)
            if names.iter().any(|item| Some(item.as_str()) == name))
        {
            self.live_quality = name.map(str::to_owned);
            self.notice = None;
        }
    }

    /// Real qualities, once the engine answered. The first one is preselected.
    pub fn selected_format(&self) -> Option<&str> {
        self.selected_format.as_deref()
    }

    pub fn select_format(&mut self, id: Option<&str>) {
        self.selected_format = id
            .filter(|id| self.formats.iter().any(|format| format.id == *id))
            .map(str::to_owned);
        self.best_available = false;
    }

    /// The explicit choice to let the engine pick the quality itself. Only
    /// offered after the listing failed; never implied by a failure.
    pub fn best_available(&self) -> bool {
        self.best_available
    }

    pub fn choose_best_available(&mut self) -> bool {
        if !matches!(self.lookup, LookupState::ListingFailed(_)) {
            return false;
        }
        self.best_available = true;
        self.selected_format = None;
        true
    }

    pub fn extent(&self) -> Extent {
        self.extent
    }

    /// A clip is always complete, so a range selection is not kept for it.
    pub fn set_extent(&mut self, extent: Extent) {
        let clip = self
            .link
            .as_ref()
            .is_some_and(|link| link.kind() == LinkKind::Clip);
        self.extent = if clip { Extent::Full } else { extent };
        self.section_problem = None;
    }

    pub fn set_range(&mut self, start: &str, end: &str) {
        self.start = start.to_owned();
        self.end = end.to_owned();
        self.section_problem = None;
    }

    pub fn set_destination(&mut self, path: &str) {
        self.destination = path.to_owned();
    }

    fn ffmpeg_ready(&self) -> bool {
        matches!(self.engine, EngineStatus::Ready { ffmpeg: true, .. })
    }

    /// Whether every choice needed to register the work is present.
    pub fn can_enqueue(&self) -> bool {
        let EngineStatus::Ready { .. } = self.engine else {
            return false;
        };
        let Some(link) = &self.link else {
            return false;
        };
        if self.filename_preview().is_err() { return false; }
        let wait = self.channel_wait(link);
        if wait.is_err() { return false; }
        if (self.live_now && link.is_live()) || (wait.ok().flatten().is_some() && !matches!(self.lookup, LookupState::Loading)) {
            return !self.destination.trim().is_empty() && (self.live_now || self.ffmpeg_ready() || !matches!(self.engine, EngineStatus::Ready { ffmpeg: false, .. }));
        }
        if !matches!(self.lookup, LookupState::Ready) && !self.best_available {
            return false;
        }
        if self.extent != Extent::Full && link.kind() == LinkKind::Clip {
            return false;
        }
        if self.destination.trim().is_empty() {
            return false;
        }
        !(link.kind() == LinkKind::Vod && !self.ffmpeg_ready())
    }

    /// Registers the prepared work. It never starts a second download: the
    /// queue waits for the active one.
    pub fn enqueue(&mut self) -> bool {
        self.section_problem = None;
        self.notice = None;
        if !matches!(self.engine, EngineStatus::Ready { .. }) {
            self.notice = Some("Verify twitch-dlp before preparing a download.".to_owned());
            return false;
        }
        let Some(link) = self.link.clone() else {
            self.notice = Some("Look up a valid link before adding a download.".to_owned());
            return false;
        };
        let live = self.live_now && link.is_live();
        let wait = match self.channel_wait(&link) {
            Ok(wait) => wait,
            Err(message) => { self.notice = Some(message.into()); return false; }
        };
        let waiting = wait.is_some() && !matches!(self.lookup, LookupState::Loading);
        if !live && !waiting && !matches!(self.lookup, LookupState::Ready) && !self.best_available {
            self.notice = Some("Look up the link to choose a quality.".to_owned());
            return false;
        }
        if !live && (link.kind() == LinkKind::Vod || link.is_live()) && !self.ffmpeg_ready() {
            self.notice = Some(
                "FFmpeg is unavailable and is required for VOD downloads. Clips can still be downloaded."
                    .to_owned(),
            );
            return false;
        }
        if self.destination.trim().is_empty() {
            self.notice = Some("Choose a destination folder.".to_owned());
            return false;
        }
        let destination = match std::path::absolute(self.destination.trim()) {
            Ok(path) => path,
            Err(error) => {
                self.notice = Some(format!("Could not resolve the destination folder: {error}"));
                return false;
            }
        };
        let request = Request::new(link, destination);
        let request = if live {
            let Some(minutes) = self.live_minutes.trim().parse::<u32>().ok()
                .filter(|&minutes| Section::from_minutes("", minutes).is_ok())
            else {
                self.notice = Some("Enter positive whole minutes under 100 hours.".into());
                return false;
            };
            request.with_live_from_now(minutes).with_format(self.live_quality.clone())
        } else {
            let Some(request) = self.archive_request(request) else {
                return false;
            };
            self.saved.quality = self.selected_format.clone().unwrap_or_default();
            request
        };
        let metadata = self.metadata.as_ref();
        let name = match resolve_filename(
            &self.name_template,
            &filename_identifier(request.link()),
            if live { None } else { metadata.and_then(|m| m.title.as_deref()) },
            metadata.and_then(|m| m.streamer.as_deref()),
            if live { None } else { metadata.and_then(|m| m.date.as_deref()) },
        ) {
            Ok(name) => name,
            Err(problem) => { self.notice = Some(problem.detail); return false; }
        };
        let request = request.with_filename(Some(name)).with_wait_minutes(wait);
        self.transport.send(Command::Enqueue { request });
        self.pending_enqueues += 1;
        self.notice = Some("Download added to the queue.".to_owned());
        true
    }

    pub fn channel_wait_problem(&self) -> Option<&'static str> {
        self.link.as_ref().filter(|link| link.is_live()).and_then(|link| self.channel_wait(link).err())
    }

    pub fn waits_for_channel(&self) -> bool {
        self.link.as_ref().is_some_and(|link| link.is_live() && self.channel_wait(link).ok().flatten().is_some())
            && !matches!(self.lookup, LookupState::Loading)
    }

    pub fn filename_preview(&self) -> Result<String, String> {
        let Some(link) = &self.link else { return Ok(String::new()); };
        let metadata = self.metadata.as_ref();
        let live_now = self.live_now && link.is_live();
        resolve_filename(
            &self.name_template,
            &filename_identifier(link),
            if live_now { None } else { metadata.and_then(|m| m.title.as_deref()) },
            metadata.and_then(|m| m.streamer.as_deref()),
            if live_now { None } else { metadata.and_then(|m| m.date.as_deref()) },
        ).map_err(|p| p.detail)
    }

    fn channel_wait(&self, link: &Link) -> Result<Option<u32>, &'static str> {
        if !link.is_live() { return Ok(None); }
        match self.live_wait_minutes.trim() {
            "" | "0" => Ok(None),
            value => value.parse::<u32>().ok().filter(|m| (1..=1440).contains(m))
                .map(Some).ok_or("Enter wait minutes from 1 to 1440, or leave blank."),
        }
    }

    fn archive_request(&mut self, request: Request) -> Option<Request> {
        let section = match (request.link().kind(), self.extent) {
            (LinkKind::Clip, _) | (_, Extent::Full) => Ok(None),
            (_, Extent::Range) => Section::parse(&self.start, &self.end)
                .map(Some)
                .map_err(|_| "The range needs an end after its start."),
            (_, Extent::Minutes) => self
                .minutes
                .trim()
                .parse::<u32>()
                .ok()
                .and_then(|minutes| Section::from_minutes(&self.start, minutes).ok())
                .map(Some)
                .ok_or("Check the start and use positive whole minutes. End before 100 hours."),
            (_, Extent::ToEnd) => {
                let start = match self.start.trim() {
                    "" => "00:00",
                    value => value,
                };
                Section::parse(start, "inf")
                    .map(Some)
                    .map_err(|_| "Enter the start as MM:SS or HH:MM:SS.")
            }
        };
        let section = match section {
            Ok(section) => section,
            Err(message) => {
                self.section_problem = Some(message.to_owned());
                return None;
            }
        };
        if self.extent == Extent::Range && !request.link().is_live()
            && let Some(duration) = self.metadata.as_ref().and_then(|m| m.duration)
            && section.as_ref().is_some_and(|s| s.end_seconds() > duration)
        {
            self.section_problem = Some("Choose a range within the video duration.".into());
            return None;
        }
        let rate_limit = match self.rate_limit.trim() {
            "" => None,
            value => match value.parse::<u32>() {
                Ok(limit) if limit > 0 => Some(limit),
                _ => {
                    self.notice = Some("Enter a positive rate limit in KiB/s or leave it blank.".into());
                    return None;
                }
            },
        };
        let mut request = request
            .with_rate_limit(rate_limit)
            .with_downloader(self.downloader);
        if request.link().kind() == LinkKind::Vod {
            request = request
                .with_audio_policy(self.audio_policy)
                .with_keep_fragments(self.keep_fragments);
        }
        if !self.best_available {
            request = request.with_format(self.selected_format.clone());
        }
        if let Some(section) = section {
            request = request.with_section(section);
        }
        Some(request)
    }

    /// Whether anything would be lost by closing: an active download, waiting
    /// work, or work that was just handed to the worker.
    pub fn needs_confirmation(&self) -> bool {
        self.active.is_some()
            || self.pending_enqueues > 0
            || self
                .jobs
                .iter()
                .any(|job| matches!(job.state, JobState::Queued))
    }

    /// The window close button asks first when work would be lost.
    pub fn request_close(&mut self) {
        if self.close != CloseState::Open {
            return;
        }
        if self.needs_confirmation() {
            self.close = CloseState::Confirming;
        } else {
            self.begin_shutdown();
        }
    }

    pub fn cancel_close(&mut self) {
        if self.close == CloseState::Confirming {
            self.close = CloseState::Open;
        }
    }

    /// Confirmed close: the worker stops the active download and keeps its
    /// partial files. The window only closes after the worker reports back.
    pub fn confirm_close(&mut self) {
        if self.close == CloseState::Confirming {
            self.begin_shutdown();
        }
    }

    fn begin_shutdown(&mut self) {
        if self.is_closing() {
            return;
        }
        self.checkpoint();
        self.close = CloseState::Closing;
        self.transport.send(Command::Shutdown);
    }

    pub fn is_closing(&self) -> bool {
        matches!(self.close, CloseState::Closing | CloseState::Closed)
    }

    /// True once after the worker finished stopping everything.
    pub fn take_exit(&mut self) -> bool {
        std::mem::take(&mut self.exit)
    }

    /// Wait for the worker snapshot before showing a changed process state.
    pub fn toggle_pause(&mut self, id: JobId) {
        if self.active != Some(id) || self.is_closing() {
            return;
        }
        match self.jobs.iter().find(|job| job.id == id).map(|job| &job.state) {
            Some(JobState::Running) => self.transport.send(Command::Pause(id)),
            Some(JobState::Paused) => self.transport.send(Command::Resume(id)),
            _ => {}
        }
    }

    pub fn cancel_job(&mut self, id: JobId) -> bool {
        let Some(index) = self.jobs.iter().position(|job| job.id == id) else {
            return false;
        };
        if !matches!(
            self.jobs[index].state,
            JobState::Queued | JobState::Running | JobState::Paused
        ) {
            return false;
        }
        self.jobs[index].state = JobState::Cancelled;
        self.transport.send(Command::Cancel(id));
        true
    }

    pub fn retry_job(&mut self, id: JobId) -> bool {
        let Some(index) = self.jobs.iter().position(|job| job.id == id) else {
            return false;
        };
        if !self.jobs[index].can_retry {
            return false;
        }
        self.jobs[index].state = JobState::Queued;
        self.jobs[index].progress = Progress::Indeterminate;
        self.transport.send(Command::Retry(id));
        true
    }

    pub fn repair_job(&mut self, id: JobId) -> bool {
        let Some(index) = self.jobs.iter().position(|job| job.id == id) else { return false; };
        if !self.jobs[index].resumable { return false; }
        self.jobs[index].state = JobState::Queued;
        self.jobs[index].progress = Progress::Indeterminate;
        self.jobs[index].resumable = false;
        self.transport.send(Command::Repair(id));
        true
    }

    pub fn discard_job(&mut self, id: JobId) -> bool {
        let Some(index) = self.jobs.iter().position(|job| job.id == id) else {
            return false;
        };
        if !self.jobs[index].state.is_terminal() {
            return false;
        }
        self.jobs[index].state = JobState::Discarded;
        self.transport.send(Command::Discard(id));
        true
    }

    pub fn can_clear_terminal_jobs(&self) -> bool {
        !self.is_closing()
            && self
                .jobs
                .iter()
                .any(|job| Some(job.id) != self.active && job.state.is_terminal())
    }

    pub fn clear_terminal_jobs(&mut self) {
        if self.can_clear_terminal_jobs() {
            // Leave the visible rows alone until the worker publishes its queue.
            self.transport.send(Command::ClearTerminal);
        }
    }

    /// Applies everything the worker produced since the last frame.
    pub fn poll(&mut self) {
        let mut changed = false;
        for event in self.transport.drain() {
            changed |= matches!(
                event,
                Event::Jobs { .. } | Event::Enqueued | Event::Verified { .. }
            );
            self.apply(event);
        }
        if changed && !self.is_closing() && self.restoring.is_none() {
            self.checkpoint();
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::Verified {
                version,
                vod,
                recovery,
            } => {
                let Some(settings) = self.verification.take() else {
                    return;
                };
                if self.is_closing() {
                    return;
                }
                match version {
                    Ok(version) => {
                        self.ffmpeg_problem = vod.err().map(|problem| problem.detail);
                        let ffmpeg = self.ffmpeg_problem.is_none();
                        self.engine = EngineStatus::Ready { version, ffmpeg };
                        self.verified = if let Some(Recovery::Recovered { engine, node }) = recovery
                        {
                            self.recovered_node = Some(node);
                            Some(engine)
                        } else {
                            settings.engine()
                        };
                        if let Some(engine) = self.verified.clone() {
                            self.transport.send(Command::Adopt { engine });
                        }
                    }
                    Err(problem) => {
                        self.engine = EngineStatus::Failed(problem);
                        self.ffmpeg_problem = None;
                        self.recovery_blocked = matches!(recovery, Some(Recovery::Blocked));
                    }
                }
            }
            Event::Metadata { generation, metadata } => {
                if generation == self.generation && !self.is_closing() {
                    self.metadata = Some(metadata);
                }
            }
            Event::LiveQualities { generation, result } => {
                if generation == self.live_quality_generation
                    && self.recording_now()
                    && !self.is_closing()
                    && self.live_qualities == LiveQualities::Loading
                {
                    self.live_qualities = match result {
                        Ok(names) => LiveQualities::Ready(names),
                        Err(problem) => LiveQualities::Failed(problem),
                    };
                }
            }
            Event::Formats { generation, result } => {
                // An answer for a link that was edited meanwhile is ignored.
                if generation != self.generation {
                    return;
                }
                match result {
                    Ok(formats) if !formats.is_empty() => {
                        self.formats = formats;
                        self.selected_format = self
                            .formats
                            .iter()
                            .find(|f| f.id == self.saved.quality)
                            .or_else(|| self.formats.first())
                            .map(|f| f.id.clone());
                        self.lookup = LookupState::Ready;
                        self.best_available = false;
                        self.link_problem = None;
                    }
                    Ok(_) => {
                        self.lookup = LookupState::ListingFailed(Problem {
                            kind: ProblemKind::Listing,
                            detail: "twitch-dlp did not report any playable formats.".to_owned(),
                        });
                    }
                    Err(problem) => {
                        self.lookup = match problem.kind {
                            ProblemKind::Unavailable => {
                                LookupState::Unavailable(problem.detail.clone())
                            }
                            ProblemKind::Engine => LookupState::EngineFailed(problem),
                            ProblemKind::Link => LookupState::LinkFailed(problem),
                            _ => LookupState::ListingFailed(problem),
                        };
                    }
                }
            }
            Event::Transfer { id, transfer } => {
                if self.active == Some(id) {
                    self.transfer = transfer;
                }
            }
            Event::Jobs { jobs, active } => {
                if self.active != active {
                    self.transfer = Transfer::default();
                }
                self.jobs = jobs;
                self.remember_finished();
                self.active = active;
            }
            Event::Enqueued | Event::Resumed => {
                if let Some(index) = self.restoring.take() {
                    self.saved.records.remove(index);
                }
                // The worker publishes the accepted job before this acknowledgement.
                // Save it now, before shutdown publishes the cancelled queue.
                if self.is_closing() && self.pending_enqueues > 0 {
                    self.checkpoint();
                }
                self.pending_enqueues = self.pending_enqueues.saturating_sub(1);
            }
            Event::EnqueueRejected { problem } => {
                self.restoring = None;
                self.pending_enqueues = self.pending_enqueues.saturating_sub(1);
                self.notice = Some(problem.detail);
            }
            Event::CommandFailed { problem } => {
                self.notice = Some(problem.detail);
            }
            Event::Closed => {
                self.close = CloseState::Closed;
                self.exit = true;
            }
        }
    }
}

#[cfg(test)]
#[test]
fn channel_modes_keep_archive_options_out_of_streamlink() {
    #[derive(Default)]
    struct Recorder {
        events: Vec<Event>,
        requests: Vec<Request>,
    }
    impl Transport for Recorder {
        fn send(&mut self, command: Command) {
            match command {
                Command::Lookup { generation, .. } => self.events.push(Event::Formats {
                    generation,
                    result: Err(Problem {
                        kind: ProblemKind::Unavailable,
                        detail: "No archive".into(),
                    }),
                }),
                Command::Enqueue { request } => self.requests.push(request),
                _ => {}
            }
        }
        fn drain(&mut self) -> Vec<Event> {
            std::mem::take(&mut self.events)
        }
    }
    let mut app = App::new(Recorder::default(), EngineSettings::new("fixture"));
    app.transport_mut().events.push(Event::Verified {
        version: Ok("fixture".into()),
        vod: Err(Problem { kind: ProblemKind::Engine, detail: "No FFmpeg".into() }),
        recovery: None,
    });
    app.poll();
    app.set_destination(".");
    app.edit_link("https://www.twitch.tv/example");
    app.lookup();
    app.poll();
    assert!(matches!(app.lookup, LookupState::Unavailable(_)));
    assert!(!app.live_now);
    assert_eq!(app.live_minutes, "30");
    assert!(!app.can_enqueue());
    app.set_live_now(true);
    app.downloader = Downloader::Curl;
    app.audio_policy = AudioPolicy::Any;
    app.keep_fragments = true;
    app.rate_limit = "invalid".into();
    app.set_extent(Extent::Range);
    for invalid in ["", "0", "1.5", "6000"] {
        app.live_minutes = invalid.into();
        assert!(!app.enqueue());
        assert_eq!(app.notice.as_deref(), Some("Enter positive whole minutes under 100 hours."));
        assert!(!app.needs_confirmation());
        assert!(app.transport().requests.is_empty());
    }
    app.live_minutes = " 7 ".into();
    assert!(app.can_enqueue());
    assert!(app.enqueue());
    let live = &app.transport().requests[0];
    assert_eq!(live.live_from_now(), Some(7));
    assert_eq!(live.format(), None);
    assert!(live.section().is_none());
    assert_eq!(live.rate_limit(), None);
    assert_eq!(live.downloader(), Downloader::Fetch);
    assert_eq!(live.audio_policy(), AudioPolicy::Auto);
    assert!(!live.keep_fragments());

    app.set_live_now(false);
    app.engine = EngineStatus::Ready { version: "fixture".into(), ffmpeg: true };
    app.lookup = LookupState::Ready;
    app.set_range("00:00", "01:00");
    app.rate_limit = "512".into();
    assert!(app.enqueue());
    let archive = &app.transport().requests[1];
    assert_eq!(archive.live_from_now(), None);
    assert_eq!(archive.section().unwrap().end_seconds(), 60);
    assert_eq!(archive.rate_limit(), Some(512));
    assert_eq!(archive.downloader(), Downloader::Curl);
    assert_eq!(archive.audio_policy(), AudioPolicy::Any);
    assert!(archive.keep_fragments());
    app.set_live_now(true);
    app.edit_link("https://clips.twitch.tv/ExampleClip");
    assert!(!app.live_now);
    app.lookup();
    app.lookup = LookupState::Ready;
    assert!(app.enqueue());
    let clip = &app.transport().requests[2];
    assert_eq!(clip.live_from_now(), None);
    assert!(clip.section().is_none());
    assert_eq!(clip.audio_policy(), AudioPolicy::Auto);
    assert!(!clip.keep_fragments());
}

#[cfg(test)]
#[test]
fn metadata_is_optional_and_belongs_to_one_lookup() {
    #[derive(Default)]
    struct Fixture {
        generation: u64,
        events: Vec<Event>,
    }
    impl Transport for Fixture {
        fn send(&mut self, command: Command) {
            if let Command::Lookup { generation, .. } = command {
                self.generation = generation;
            }
        }
        fn drain(&mut self) -> Vec<Event> {
            std::mem::take(&mut self.events)
        }
    }
    let mut app = App::new(Fixture::default(), EngineSettings::new("fixture"));
    app.transport_mut().events.push(Event::Verified {
        version: Ok("0.6.8".into()),
        vod: Ok(()),
        recovery: None,
    });
    app.poll();
    app.edit_link("https://twitch.tv/videos/123");
    app.lookup();
    let first = app.transport().generation;
    let details = |generation| Event::Metadata {
        generation,
        metadata: Metadata { duration: Some(60), ..Metadata::default() },
    };
    app.transport_mut().events.push(details(first));
    app.poll();
    assert_eq!(app.lookup, LookupState::Loading);
    assert_eq!(app.metadata.as_ref().unwrap().duration, Some(60));
    app.lookup();
    let generation = app.transport().generation;
    app.transport_mut().events.extend([
        details(first),
        Event::Formats {
            generation,
            result: Ok(vec![Format { id: "720p".into(), resolution: None, fps: None }]),
        },
    ]);
    app.poll();
    assert_eq!(app.metadata, None);
    assert_eq!(app.lookup, LookupState::Ready);
    app.transport_mut().events.push(details(generation));
    app.poll();
    assert_eq!(app.metadata.as_ref().unwrap().duration, Some(60));
    assert_eq!(app.selected_format(), Some("720p"));
    app.edit_link("");
    assert_eq!(app.metadata, None);
}
