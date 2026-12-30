//! One download attempt: engine arguments, live progress and safe publishing.
//!
//! The engine is always started directly — never through a shell — with the
//! link, the chosen format, the staging output path and, for a VOD range, the
//! approximate section. Progress is only reported when the engine itself
//! prints a fragment counter; clips stay indeterminate.

use std::{
    fs, io,
    io::{BufRead, BufReader, Read},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

use crate::{Engine, Link, LinkKind, Problem, ProblemKind, engine::terminal_diagnostic};

/// A graceful stop is escalated to `SIGKILL` when the engine ignores it.
/// How long the output pipes may stay open after the engine has exited.
const DRAIN_GRACE: Duration = Duration::from_millis(250);
/// File the engine is asked to produce inside its staging folder.
pub(crate) const STAGED_FILE: &str = "download.mp4";
/// App-owned folder that holds every staging folder inside the destination.
pub(crate) const STAGING_FOLDER: &str = ".twitch-dlp-ui";

/// An approximate fragment range for a VOD.
///
/// `twitch-dlp` cuts on fragments, so the range is never frame accurate; the
/// interval is passed to the engine with its approximate-section marker.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Section {
    start: u32,
    end: u32,
}

impl Section {
    /// Parses `MM:SS` or `HH:MM:SS` bounds and rejects an end that is not
    /// strictly after the start. Use `inf` to continue to the end of the VOD.
    pub fn parse(start: &str, end: &str) -> Result<Self, Problem> {
        let start = parse_time(start)?;
        let end = if end.trim() == "inf" {
            Self::OPEN_END
        } else {
            parse_time(end)?
        };
        if end <= start {
            return Err(Problem::new(
                ProblemKind::Link,
                "A VOD range needs an end after its start.",
            ));
        }
        Ok(Self { start, end })
    }

    /// Sentinel returned by `end_seconds` for an open-ended section.
    pub const OPEN_END: u32 = u32::MAX;

    /// Select a duration in minutes from zero, a whole minute or a clock time.
    pub fn from_minutes(start: &str, minutes: u32) -> Result<Self, Problem> {
        let start = match start.trim() {
            "" => 0,
            time if time.contains(':') => parse_time(time)?,
            value => parse_time(&format!("{value}:00"))?,
        };
        let end = minutes
            .checked_mul(60)
            .and_then(|duration| start.checked_add(duration))
            .filter(|&end| end > start && end < 100 * 3600)
            .ok_or_else(|| {
                Problem::new(
                    ProblemKind::Link,
                    "Choose a positive duration ending before 100 hours.",
                )
            })?;
        Ok(Self { start, end })
    }

    pub fn start_seconds(&self) -> u32 {
        self.start
    }

    pub fn end_seconds(&self) -> u32 {
        self.end
    }

    /// Value handed to `--download-sections`, for example `*00:15:00-00:25:00`.
    pub fn engine_arg(&self) -> String {
        format!("*{}-{}", clock(self.start), clock(self.end))
    }

    fn file_suffix(&self) -> String {
        let label = |seconds| {
            if seconds == Self::OPEN_END {
                "inf".to_owned()
            } else {
                format!("{:02}h{:02}m{:02}s", seconds / 3600, seconds / 60 % 60, seconds % 60)
            }
        };
        format!("-{}-{}", label(self.start), label(self.end))
    }
}

fn clock(seconds: u32) -> String {
    if seconds == Section::OPEN_END {
        return "inf".to_owned();
    }
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

fn parse_time(value: &str) -> Result<u32, Problem> {
    let invalid = || {
        Problem::new(
            ProblemKind::Link,
            "Use a time like 15:00 or 1:15:00 for the range.",
        )
    };
    let parts: Vec<&str> = value.trim().split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return Err(invalid());
    }
    let mut seconds = 0u32;
    for (index, part) in parts.iter().enumerate() {
        let digits =
            !part.is_empty() && part.len() <= 3 && part.bytes().all(|b| b.is_ascii_digit());
        if !digits {
            return Err(invalid());
        }
        let number: u32 = part.parse().map_err(|_| invalid())?;
        // Only the leading part may exceed a minute, for example the hours of
        // `1:15:00` or the minutes of a long `75:00` range.
        if index > 0 && number > 59 {
            return Err(invalid());
        }
        seconds = seconds
            .checked_mul(60)
            .and_then(|total| total.checked_add(number))
            .ok_or_else(invalid)?;
    }
    Ok(seconds)
}

/// What the engine has reported about a running download.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    /// No usable fraction is known, either because nothing was reported yet or
    /// because the media is a clip.
    Indeterminate,
    /// Fragment `done` of `total`, as printed by the engine for a VOD.
    Fragments { done: u64, total: u64 },
}

impl Progress {
    /// Whole percentage derived from an observed fragment counter.
    pub fn percent(&self) -> Option<u8> {
        match self {
            Self::Indeterminate => None,
            Self::Fragments { done, total } => {
                Some(u8::try_from(done * 100 / total).unwrap_or(100).min(100))
            }
        }
    }
}

/// Observations, not extrapolated totals. A growing playlist has no reliable ETA.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Transfer {
    pub bytes: Option<u64>,
    pub bytes_per_second: Option<u64>,
    pub eta_seconds: Option<u64>,
}

/// Transfer backend for twitch-dlp. Fetch is the engine default.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Downloader {
    #[default]
    Fetch,
    Curl,
    Aria2c,
}

/// How twitch-dlp handles muted fragments. Auto leaves the choice to the engine.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AudioPolicy {
    #[default]
    Auto,
    Quality,
    Any,
    SameFormat,
    Off,
}

/// A VOD, channel or clip download as prepared by the window.
#[derive(Clone, Debug)]
pub struct Request {
    link: Link,
    format: Option<String>,
    destination: PathBuf,
    section: Option<Section>,
    rate_limit: Option<u32>,
    live_from_now: Option<u32>,
    downloader: Downloader,
    audio_policy: AudioPolicy,
    keep_fragments: bool,
    filename: Option<String>,
    wait_minutes: Option<u32>,
}

impl Request {
    pub fn new(link: Link, destination: impl Into<PathBuf>) -> Self {
        Self {
            link,
            format: None,
            destination: destination.into(),
            section: None,
            rate_limit: None,
            live_from_now: None,
            downloader: Downloader::Fetch,
            audio_policy: AudioPolicy::Auto,
            keep_fragments: false,
            filename: None,
            wait_minutes: None,
        }
    }

    /// Selected format identifier, or `None` for the engine's own best pick.
    pub fn with_format(mut self, format: Option<String>) -> Self {
        self.format = format;
        self
    }

    pub fn with_section(mut self, section: Section) -> Self {
        self.section = Some(section);
        self
    }

    /// Cap the transfer in KiB/s. None means unlimited; enqueue rejects zero.
    pub fn with_rate_limit(mut self, rate_limit: Option<u32>) -> Self {
        self.rate_limit = rate_limit;
        self
    }

    pub fn rate_limit(&self) -> Option<u32> {
        self.rate_limit
    }

    /// Capture the channel's live edge with Streamlink instead of the growing VOD.
    pub fn with_live_from_now(mut self, minutes: u32) -> Self {
        self.live_from_now = Some(minutes);
        self
    }

    pub fn live_from_now(&self) -> Option<u32> {
        self.live_from_now
    }

    pub fn with_downloader(mut self, downloader: Downloader) -> Self {
        self.downloader = downloader;
        self
    }

    pub fn downloader(&self) -> Downloader {
        self.downloader
    }

    pub fn with_audio_policy(mut self, policy: AudioPolicy) -> Self {
        self.audio_policy = policy;
        self
    }

    pub fn audio_policy(&self) -> AudioPolicy {
        self.audio_policy
    }

    /// Save the downloaded fragments beside the media in a .fragments folder.
    pub fn with_keep_fragments(mut self, keep: bool) -> Self {
        self.keep_fragments = keep;
        self
    }

    pub fn keep_fragments(&self) -> bool {
        self.keep_fragments
    }

    /// Final filename stem shown in the destination. The extension and range
    /// suffix are composed when publishing.
    pub fn with_filename(mut self, filename: Option<String>) -> Self {
        self.filename = filename;
        self
    }

    pub fn filename(&self) -> Option<&str> {
        self.filename.as_deref()
    }

    /// Ask the queue to retry a channel download every ten seconds for this
    /// many minutes. The engine itself is not given a wait flag.
    pub fn with_wait_minutes(mut self, minutes: Option<u32>) -> Self {
        self.wait_minutes = minutes;
        self
    }

    pub fn wait_minutes(&self) -> Option<u32> {
        self.wait_minutes
    }

    pub fn link(&self) -> &Link {
        &self.link
    }

    pub fn format(&self) -> Option<&str> {
        self.format.as_deref()
    }

    pub fn destination(&self) -> &Path {
        &self.destination
    }

    pub fn section(&self) -> Option<&Section> {
        self.section.as_ref()
    }

    /// Rejects combinations the engine cannot be asked to perform and format
    /// identifiers that would not be safe to hand to it as a single argument.
    pub(crate) fn validate(&self) -> Result<(), Problem> {
        if self.destination.as_os_str().is_empty() {
            return Err(Problem::new(
                ProblemKind::Link,
                "Choose a destination folder for the download.",
            ));
        }
        if let Some(minutes) = self.wait_minutes
            && (!self.link.is_live() || !(1..=1440).contains(&minutes))
        {
            return Err(Problem::new(ProblemKind::Link, "Channel wait must be between 1 and 1440 minutes and only applies to channels."));
        }
        if let Some(name) = &self.filename
            && (name.is_empty() || name.len() > 720 || name.trim() != name
                || name == "." || name == ".." || name.ends_with('.')
                || name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')))
        {
            return Err(Problem::new(ProblemKind::Link, "That filename is not usable on disk."));
        }
        if self.rate_limit == Some(0) {
            return Err(Problem::new(
                ProblemKind::Link,
                "Choose a positive rate limit in KiB/s or leave it blank.",
            ));
        }
        if let Some(minutes) = self.live_from_now {
            if !self.link.is_live() {
                return Err(Problem::new(ProblemKind::Link, "Record from now requires a channel URL."));
            }
            Section::from_minutes("", minutes)?;
            if self.section.is_some() || self.rate_limit.is_some()
                || self.downloader != Downloader::Fetch || self.audio_policy != AudioPolicy::Auto
                || self.keep_fragments
            {
                return Err(Problem::new(
                    ProblemKind::Link,
                    "Record from now cannot use a VOD range or twitch-dlp transfer options.",
                ));
            }
        }
        if self.link.kind() == LinkKind::Clip && (self.keep_fragments || self.audio_policy != AudioPolicy::Auto) {
            return Err(Problem::new(
                ProblemKind::Link,
                "Audio unmuting and fragment retention require a VOD.",
            ));
        }
        if self.section.is_some() && self.link.kind() == LinkKind::Clip {
            return Err(Problem::new(
                ProblemKind::Link,
                "A range applies only to VODs; clips download in full.",
            ));
        }
        if let Some(format) = &self.format {
            let safe = !format.is_empty()
                && !format.starts_with('-')
                && format.len() <= 64
                && format
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
            if !safe || matches!(format.as_str(), "." | "..") {
                return Err(Problem::new(
                    ProblemKind::Link,
                    if self.live_from_now.is_some() {
                        "Choose a single Streamlink quality."
                    } else {
                        "That format identifier cannot be passed to twitch-dlp."
                    },
                ));
            }
        }
        Ok(())
    }

    /// Reassemble existing fragments without requesting the network. The engine
    /// keeps fragments for this mode, so the app removes its private staging
    /// only after the successfully merged file has been published.
    fn repair_command(&self, engine: &Engine, output: &Path) -> Command {
        let mut command = engine.command();
        command.arg("--merge-fragments").arg(output);
        if self.link.kind() == LinkKind::Vod {
            if let Some(section) = self.section() {
                command.arg("--download-sections").arg(section.engine_arg());
            }
            if let Some(policy) = match self.audio_policy {
                AudioPolicy::Auto => None,
                AudioPolicy::Quality => Some("quality"),
                AudioPolicy::Any => Some("any"),
                AudioPolicy::SameFormat => Some("same_format"),
                AudioPolicy::Off => Some("off"),
            } {
                command.args(["--unmute", policy]);
            }
        }
        command
    }

    fn command(&self, engine: &Engine, output: &Path) -> Result<Command, Problem> {
        let format = self.format().unwrap_or("best");
        if let Some(minutes) = self.live_from_now {
            let mut command = crate::streamlink::command(engine);
            let channel = self.link.channel_url().expect("validated channel link");
            command.arg("--stream-segmented-duration")
                .arg(clock(minutes * 60))
                .arg("-o").arg(output)
                .arg(channel)
                .arg(format);
            return Ok(command);
        }

        if self.link.kind() == LinkKind::Vod {
            engine.verify_vod_support()?;
        }
        let mut command = engine.command();
        self.link.add_to(&mut command);
        command.args(["-f", format, "-o"]).arg(output);
        if let Some(section) = self.section() {
            command.arg("--download-sections").arg(section.engine_arg());
        }
        if let Some(limit) = self.rate_limit() {
            command.arg("--limit-rate").arg(format!("{limit}K"));
        }
        match self.downloader {
            Downloader::Fetch => {}
            Downloader::Curl => { command.args(["--downloader", "curl"]); }
            Downloader::Aria2c => { command.args(["--downloader", "aria2c"]); }
        }
        let policy = match self.audio_policy {
            AudioPolicy::Auto => None,
            AudioPolicy::Quality => Some("quality"),
            AudioPolicy::Any => Some("any"),
            AudioPolicy::SameFormat => Some("same_format"),
            AudioPolicy::Off => Some("off"),
        };
        if let Some(policy) = policy {
            command.args(["--unmute", policy]);
        }
        if self.keep_fragments {
            command.arg("--keep-fragments");
        }
        Ok(command)
    }

    /// File name stem derived from the link, without a section suffix.
    pub(crate) fn stem(&self) -> String {
        filename_identifier(&self.link)
    }

    /// Stem used when the finished file is published in the destination.
    pub(crate) fn published_stem(&self) -> String {
        let stem = self.filename.clone().unwrap_or_else(|| self.stem());
        match &self.section {
            Some(section) => format!("{}{}", stem, section.file_suffix()),
            None => stem,
        }
    }
}

/// Link-derived identifier for defaults, staging folders and `{id}`.
pub fn filename_identifier(link: &Link) -> String {
    let trimmed = link.as_str().split(['?', '#']).next().unwrap_or_default().trim_end_matches('/');
    let raw = trimmed.rsplit('/').next().unwrap_or_default();
    let stem: String = raw.chars().take(80).map(|c| {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' }
    }).collect();
    let stem = stem.trim_start_matches('.').to_owned();
    if stem.is_empty() || stem.chars().all(|c| c == '-') { "download".to_owned() } else { stem }
}

/// Expand only the documented placeholders, then make a single safe filename.
/// Missing metadata is an error rather than an empty or invented value.
pub fn resolve_filename(
    template: &str,
    id: &str,
    title: Option<&str>,
    streamer: Option<&str>,
    date: Option<&str>,
) -> Result<String, Problem> {
    let template = if template.trim().is_empty() { "{id}" } else { template.trim() };
    let mut output = String::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '{' {
            if chars.peek() == Some(&'{') { chars.next(); output.push('{'); continue; }
            let mut token = String::new();
            loop {
                match chars.next() {
                    Some('}') => break,
                    Some(c) if !c.is_ascii_alphabetic() && c != '_' => return Err(Problem::new(ProblemKind::Link, "Invalid filename placeholder.")),
                    Some(c) => token.push(c),
                    None => return Err(Problem::new(ProblemKind::Link, "Close the filename placeholder with }.")),
                }
            }
            let value = match token.as_str() {
                "id" => Some(id),
                "title" => title,
                "uploader" | "streamer" => streamer,
                "date" => date,
                _ => return Err(Problem::new(ProblemKind::Link, "Unknown filename placeholder. Use {title}, {uploader}, {id} or {date}.")),
            };
            let Some(value) = value.filter(|v| !v.trim().is_empty()) else {
                return Err(Problem::new(ProblemKind::Link, format!("Metadata unavailable for the {token} placeholder.")));
            };
            output.push_str(value);
        } else if c == '}' {
            if chars.peek() == Some(&'}') { chars.next(); output.push('}'); }
            else { return Err(Problem::new(ProblemKind::Link, "Unmatched } in filename template. Use }} for a literal brace.")); }
        } else {
            output.push(c);
        }
    }
    let mut clean = String::new();
    let mut pending_space = false;
    for c in output.trim().chars() {
        let c = if c.is_control() { ' ' } else if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '-' } else { c };
        if c.is_whitespace() { pending_space = !clean.is_empty(); continue; }
        if pending_space { clean.push(' '); pending_space = false; }
        clean.push(c);
    }
    let clean = clean.trim().trim_end_matches('.').trim().to_owned();
    if clean.is_empty() || clean == "." || clean == ".." {
        return Err(Problem::new(ProblemKind::Link, "Filename template produced an empty name."));
    }
    let clean: String = clean.chars().take(180).collect();
    let clean = clean.trim_end_matches([' ', '.']).to_owned();
    if clean.is_empty() || clean == "." || clean == ".." {
        return Err(Problem::new(ProblemKind::Link, "Filename template produced an empty name."));
    }
    Ok(clean)
}

enum Event {
    Line(String),
    Closed,
}

pub(crate) enum AttemptResult {
    Finished { file: PathBuf },
    Failed(Problem),
    Cancelled,
}

/// A running engine process together with everything needed to finish or stop
/// it without blocking the window.
pub(crate) struct Attempt {
    child: Child,
    events: Receiver<Event>,
    problem: Option<Problem>,
    progress: Progress,
    tracks_fragments: bool,
    keep_fragments: bool,
    program: &'static str,
    recording_channel: Option<String>,
    recording_quality: Option<String>,
    live: bool,
    transfer: Transfer,
    sampled: Option<Instant>,
    engine_rate_at: Option<Instant>,
    cancel: bool,
    closed: u8,
    exited: Option<ExitStatus>,
    exited_at: Option<Instant>,
    staging: PathBuf,
    output: PathBuf,
    destination: PathBuf,
    published_stem: String,
    repair: bool,
}

impl Attempt {
    /// Starts the engine for `request`, writing into the job's `staging` folder.
    pub(crate) fn spawn(
        engine: &Engine,
        request: &Request,
        staging: PathBuf,
        repair: bool,
    ) -> Result<Self, Problem> {
        let streamlink = !repair && request.live_from_now.is_some();
        let output = staging.join(if streamlink { "download.ts" } else { STAGED_FILE });
        let mut command = if repair { request.repair_command(engine, &output) } else { request.command(engine, &output)? };
        command
            .current_dir(&staging)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Own process group: cancelling and closing must also stop whatever the
        // engine started, for example an FFmpeg child.
        command.process_group(0);
        let mut child = command
            .spawn()
            .map_err(|error| if streamlink {
                Problem::new(ProblemKind::Engine, format!("Could not start streamlink: {error}"))
            } else {
                engine.launch_error(error)
            })?;
        let (sender, events) = mpsc::channel();
        if let Some(stream) = child.stdout.take() {
            pump(stream, sender.clone());
        }
        if let Some(stream) = child.stderr.take() {
            pump(stream, sender);
        }
        Ok(Self {
            child,
            events,
            problem: None,
            progress: Progress::Indeterminate,
            tracks_fragments: !streamlink && request.link().kind() == LinkKind::Vod,
            keep_fragments: request.keep_fragments,
            program: if streamlink { "streamlink" } else { "twitch-dlp" },
            recording_channel: request.link.channel_url().filter(|_| streamlink).map(str::to_owned),
            recording_quality: if streamlink { request.format.clone() } else { None },
            live: request.link().is_live(),
            transfer: Transfer::default(),
            sampled: None,
            engine_rate_at: None,
            cancel: false,
            closed: 0,
            exited: None,
            exited_at: None,
            staging,
            output,
            destination: request.destination().to_path_buf(),
            published_stem: request.published_stem(),
            repair,
        })
    }

    pub(crate) fn progress(&self) -> Progress {
        if self.tracks_fragments {
            self.progress
        } else {
            Progress::Indeterminate
        }
    }

    pub(crate) fn set_paused(&mut self, paused: bool) -> bool {
        let id = self.child.id();
        if self.cancel || !matches!(signal::exited_without_reaping(id), Ok(false)) {
            return false;
        }
        let signal = if paused { libc::SIGSTOP } else { libc::SIGCONT };
        if signal::send(id, signal).is_err() {
            return false;
        }
        // Never compute a rate across the interval spent stopped.
        self.sampled = None;
        self.engine_rate_at = None;
        self.transfer.bytes_per_second = None;
        self.transfer.eta_seconds = None;
        true
    }

    pub(crate) fn transfer(&mut self, running: bool) -> Transfer {
        let now = Instant::now();
        if !running || self.cancel {
            self.engine_rate_at = None;
            self.transfer.bytes_per_second = None;
            self.transfer.eta_seconds = None;
        } else if self.sampled.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
            let bytes = staged_bytes(&self.output, self.tracks_fragments);
            if self.engine_rate_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(5)) {
                self.transfer.eta_seconds = None;
                // Fragment sets can include pre-existing VOD data. Only use
                // single-file growth as a fallback for direct clip downloads.
                self.transfer.bytes_per_second = match (self.sampled, self.transfer.bytes, bytes) {
                    (Some(at), Some(old), Some(new)) if !self.tracks_fragments && new > old => {
                        let rate = (new - old) as f64 / now.duration_since(at).as_secs_f64();
                        (rate >= 1.0).then_some(rate as u64)
                    }
                    _ => None,
                };
            }
            self.transfer.bytes = bytes;
            self.sampled = Some(now);
        }
        self.transfer
    }

    /// Asks the engine and everything it started to stop; partial files stay.
    pub(crate) fn cancel(&mut self) {
        if self.cancel || self.exited.is_some() {
            return;
        }
        self.cancel = true;
        // Signal before reaping the leader: a child ignoring SIGTERM must not
        // survive just because the launcher exits first.
        if signal::to_group(self.child.id()).is_err() {
            let _ = self.child.kill();
        }
    }

    /// Reads whatever output is available and reports a result once the engine
    /// has exited. Never waits for the engine to finish.
    pub(crate) fn poll(&mut self) -> Option<AttemptResult> {
        while let Ok(event) = self.events.try_recv() {
            self.observe(event);
        }
        if self.exited_at.is_none() {
            match signal::exited_without_reaping(self.child.id()) {
                Ok(true) => self.exited_at = Some(Instant::now()),
                Ok(false) => return None,
                Err(error) => {
                    return Some(AttemptResult::Failed(Problem::new(
                        ProblemKind::Download,
                        format!("Could not inspect the download process: {error}"),
                    )));
                }
            }
        }
        if self.closed < 2 {
            if !self.exited_at.is_some_and(|at| at.elapsed() >= DRAIN_GRACE) {
                return None;
            }
            // A helper may still hold a pipe. Signal the group while its
            // leader is still unreaped, so its PID cannot be reused.
            let _ = signal::to_group(self.child.id());
        }
        match self.child.wait() {
            Ok(status) => {
                self.exited = Some(status);
                Some(self.finish(status))
            }
            Err(error) => Some(AttemptResult::Failed(Problem::new(
                ProblemKind::Download,
                format!("Could not collect the download process: {error}"),
            ))),
        }
    }

    fn observe(&mut self, event: Event) {
        let line = match event {
            Event::Line(line) => line,
            Event::Closed => {
                self.closed = self.closed.saturating_add(1);
                return;
            }
        };
        if self.tracks_fragments
            && let Some((done, total)) = fragment_progress(&line)
        {
            self.progress = Progress::Fragments { done, total };
            let (speed, eta) = engine_estimate(&line);
            self.transfer.bytes_per_second = speed;
            self.transfer.eta_seconds = if self.live || done == total { None } else { eta };
            self.engine_rate_at = Some(Instant::now());
        }
        // The engine can print `ERROR:` and still exit with code 0.
        if self.problem.is_none() {
            let text = line.trim();
            self.problem = if let Some(channel) = self.recording_channel.as_deref() {
                crate::streamlink::recording_diagnostic(text, self.recording_quality.as_deref(), channel)
            } else if text.starts_with("WARN: Keeping fragments because merging failed")
                || text == "[download] File already exists, skipping"
            {
                Some(Problem::new(ProblemKind::Download, text))
            } else {
                terminal_diagnostic(&line, ProblemKind::Download)
            };
        }
    }

    fn finish(&mut self, status: ExitStatus) -> AttemptResult {
        if self.cancel {
            return AttemptResult::Cancelled;
        }
        let problem = self.problem.take();
        if status.success() && problem.is_none() {
            return match self.publish() {
                Ok(file) => AttemptResult::Finished { file },
                Err(problem) => AttemptResult::Failed(problem),
            };
        }
        match problem {
            Some(problem) => AttemptResult::Failed(problem),
            None => AttemptResult::Failed(exit_problem(self.program, &status)),
        }
    }

    /// Moves the produced file into the destination under a name that does not
    /// exist yet. Never overwrites a file the user already has.
    fn publish(&mut self) -> Result<PathBuf, Problem> {
        let produced = self.produced_file().ok_or_else(|| {
            Problem::new(
                ProblemKind::Download,
                format!("{} finished without producing a media file.", self.program),
            )
        })?;
        let extension = produced
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|extension| {
                extension.len() <= 5
                    && !extension.is_empty()
                    && extension.bytes().all(|b| b.is_ascii_alphanumeric())
            })
            .unwrap_or("mp4")
            .to_ascii_lowercase();
        let target = place(
            &produced,
            &self.destination,
            &self.published_stem,
            &extension,
            self.keep_fragments,
        )?;
        // The staging folder is app-owned. Its identity marker has served its
        // purpose once the media is published; retained fragments stay tracked.
        let _ = fs::remove_file(self.staging.join(".tdlp-resume"));
        if self.repair {
            let _ = fs::remove_dir_all(&self.staging);
        } else {
            let _ = fs::remove_dir(&self.staging);
        }
        Ok(target)
    }

    fn produced_file(&self) -> Option<PathBuf> {
        if self.output.is_file() {
            return Some(self.output.clone());
        }
        let mut candidates: Vec<PathBuf> = fs::read_dir(&self.staging)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|extension| extension.to_str())
                        .is_some_and(|extension| {
                            matches!(
                                extension.to_ascii_lowercase().as_str(),
                                "mp4" | "mkv" | "ts" | "flv" | "mov" | "m4a"
                            )
                        })
            })
            .collect();
        (candidates.len() == 1).then(|| candidates.remove(0))
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if self.exited.is_none() {
            let _ = signal::to_group(self.child.id());
        }
        let _ = self.child.wait();
    }
}

fn pump(stream: impl Read + Send + 'static, sender: Sender<Event>) {
    thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        // Interactive engines rewrite a line with CR instead of printing LF.
        let mut buffer = Vec::new();
        while let Ok(chunk) = reader.fill_buf() {
            if chunk.is_empty() {
                break;
            }
            for &byte in chunk {
                if matches!(byte, b'\r' | b'\n') {
                    if !buffer.is_empty() {
                        let line = String::from_utf8_lossy(&buffer).into_owned();
                        if sender.send(Event::Line(line)).is_err() {
                            return;
                        }
                        buffer.clear();
                    }
                } else {
                    buffer.push(byte);
                }
            }
            let len = chunk.len();
            reader.consume(len);
        }
        if !buffer.is_empty() {
            let _ = sender.send(Event::Line(String::from_utf8_lossy(&buffer).into_owned()));
        }
        let _ = sender.send(Event::Closed);
    });
}

fn exit_problem(program: &str, status: &ExitStatus) -> Problem {
    let kind = match status.code() {
        Some(126 | 127) => ProblemKind::Engine,
        _ => ProblemKind::Download,
    };
    Problem::new(kind, format!("{program} ended with {status}."))
}

pub(crate) fn is_fragment(name: &str) -> bool {
    name.strip_prefix("download.mp4.part-Frag").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// Sample only the current attempt's media, never retained outputs or both
/// fragments and the file being assembled from them.
fn staged_bytes(output: &Path, fragments: bool) -> Option<u64> {
    if fragments {
        let mut bytes = 0u64;
        for entry in fs::read_dir(output.parent()?).ok()? {
            let entry = entry.ok()?;
            if entry.file_name().to_str().is_some_and(is_fragment) && entry.file_type().ok()?.is_file() {
                bytes = bytes.checked_add(entry.metadata().ok()?.len())?;
            }
        }
        if bytes > 0 {
            return Some(bytes);
        }
    }
    let file = fs::symlink_metadata(output).ok()?;
    file.is_file().then_some(file.len())
}

fn engine_estimate(line: &str) -> (Option<u64>, Option<u64>) {
    let Some((_, rate)) = line.rsplit_once(" at ") else {
        return (None, None);
    };
    let mut words = rate.split_whitespace();
    let speed = words.next().and_then(|value| {
        for (unit, multiplier) in [("GiB/s", 1 << 30), ("MiB/s", 1 << 20), ("KiB/s", 1024), ("B/s", 1)] {
            if let Some(number) = value.strip_suffix(unit) {
                let rate = number.parse::<f64>().ok()? * f64::from(multiplier);
                return (1.0..u64::MAX as f64).contains(&rate).then_some(rate as u64);
            }
        }
        None
    });
    let eta = speed.and_then(|_| {
        if words.next()? != "ETA" {
            return None;
        }
        let clock = words.next()?;
        let mut parts = clock.rsplit(':');
        let seconds = parts.next()?.parse::<u64>().ok()?;
        let minutes = parts.next()?.parse::<u64>().ok()?;
        let hours = parts.next().unwrap_or("0").parse::<u64>().ok()?;
        if parts.next().is_some() || minutes >= 60 || seconds >= 60 {
            return None;
        }
        hours.checked_mul(3600)?.checked_add(minutes * 60 + seconds)
    });
    (speed, eta)
}

/// Reads the fragment counter the engine prints for a VOD.
fn fragment_progress(line: &str) -> Option<(u64, u64)> {
    let line = line.trim().strip_prefix("[download] ")?;
    let (_, counter) = line.rsplit_once(" (frag ")?;
    let (done, total) = counter.strip_suffix(')')?.split_once('/')?;
    let done = done.parse::<u64>().ok()?;
    let total = total.parse::<u64>().ok()?;
    (total > 0 && done <= total).then_some((done, total))
}

/// Hard-links the finished file into place, falling back to an exclusive copy
/// on filesystems without hard links. An existing file is never replaced.
fn place(
    source: &Path,
    destination: &Path,
    stem: &str,
    extension: &str,
    keep_fragments: bool,
) -> Result<PathBuf, Problem> {
    for index in 0..1000u32 {
        let name = if index == 0 {
            format!("{stem}.{extension}")
        } else {
            // Second and later copies are numbered from 2, like a file manager.
            format!("{stem} ({copy}).{extension}", copy = index + 1)
        };
        let target = destination.join(name);
        match link_or_copy(source, &target) {
            Ok(()) => {
                if keep_fragments {
                    let folder = target.with_extension("fragments");
                    if let Err(error) = fs::create_dir(&folder) {
                        let _ = fs::remove_file(&target);
                        if error.kind() == io::ErrorKind::AlreadyExists {
                            continue;
                        }
                        return Err(fragment_problem(error));
                    }
                    if let Err(error) = save_fragments(source, &folder) {
                        let _ = fs::remove_file(&target);
                        return Err(fragment_problem(error));
                    }
                }
                let _ = fs::remove_file(source);
                return Ok(target);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(Problem::new(
                    ProblemKind::Download,
                    format!("Could not save the finished file: {error}"),
                ));
            }
        }
    }
    Err(Problem::new(
        ProblemKind::Download,
        "Could not find an unused file name in the destination folder.",
    ))
}

fn fragment_problem(error: io::Error) -> Problem {
    Problem::new(ProblemKind::Download, format!("Could not save fragments: {error}"))
}

/// Only publish regular engine fragments, never logs or earlier incomplete outputs.
/// Keep the originals available for retry until every fragment has been saved.
fn save_fragments(source: &Path, folder: &Path) -> io::Result<()> {
    let mut saved = Vec::new();
    for entry in fs::read_dir(source.parent().unwrap())? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(is_fragment) && entry.file_type()?.is_file() {
            link_or_copy(&entry.path(), &folder.join(entry.file_name()))?;
            saved.push(entry.path());
        }
    }
    for path in saved {
        let _ = fs::remove_file(path);
    }
    Ok(())
}

fn link_or_copy(source: &Path, target: &Path) -> io::Result<()> {
    match fs::hard_link(source, target) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => {
            let mut output = fs::File::create_new(target)?;
            let copied =
                fs::File::open(source).and_then(|mut input| io::copy(&mut input, &mut output));
            match copied {
                Ok(_) => Ok(()),
                Err(error) => {
                    drop(output);
                    let _ = fs::remove_file(target);
                    Err(error)
                }
            }
        }
    }
}

/// Process-group signalling for the active engine.
///
/// `std` can put the child in its own process group but cannot signal it. The
/// engine is spawned with `process_group(0)`, so its pid is also the group id
/// and a negative pid reaches the engine and anything it started.
pub(crate) mod signal {
    use std::{io, mem::MaybeUninit};

    pub(crate) fn exited_without_reaping(leader: u32) -> io::Result<bool> {
        loop {
            let mut information = MaybeUninit::<libc::siginfo_t>::zeroed();
            // SAFETY: the pointer is writable and sized for `siginfo_t`.
            // WNOWAIT observes the exit without releasing the process ID.
            let result = unsafe {
                libc::waitid(
                    libc::P_PID,
                    leader,
                    information.as_mut_ptr(),
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                )
            };
            if result == 0 {
                // SAFETY: storage was zeroed and waitid populated siginfo when
                // a child event exists. Linux leaves si_pid zero otherwise.
                return Ok(unsafe { information.assume_init().si_pid() } != 0);
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    pub(crate) fn to_group(leader: u32) -> io::Result<()> {
        send(leader, libc::SIGKILL)
    }

    pub(super) fn send(leader: u32, signal: libc::c_int) -> io::Result<()> {
        let leader = libc::pid_t::try_from(leader)
            .ok()
            .filter(|pid| *pid > 0)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        // SAFETY: a negative pid targets our child's separately created group.
        // The leader has not been reaped, so the same identifier cannot be
        // reassigned to an unrelated process group.
        if unsafe { libc::kill(-leader, signal) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}
