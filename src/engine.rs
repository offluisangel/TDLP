use std::{
    ffi::OsString,
    fmt, io,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::AtomicBool,
};

use url::Url;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkKind {
    Vod,
    Clip,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Link {
    address: String,
    kind: LinkKind,
    canonical_tracker: Option<String>,
}

impl Link {
    pub fn parse(address: &str) -> Result<Self, Problem> {
        let invalid = || {
            Problem::new(
                ProblemKind::Link,
                "Enter a Twitch VOD or clip URL, or a TwitchTracker stream URL.",
            )
        };
        let address = address.trim();
        let url = Url::parse(address).map_err(|_| invalid())?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
        {
            return Err(invalid());
        }
        let parts: Vec<_> = url
            .path()
            .trim_end_matches('/')
            .split('/')
            .skip(1)
            .collect();
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let token = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        };
        let kind = match (url.host_str(), parts.as_slice()) {
            (Some("www.twitch.tv" | "twitch.tv" | "m.twitch.tv"), ["videos", id]) if digits(id) => {
                LinkKind::Vod
            }
            (Some("www.twitch.tv" | "twitch.tv"), [channel, id])
                if token(channel) && id.strip_prefix('v').is_some_and(digits) =>
            {
                LinkKind::Vod
            }
            (Some("player.twitch.tv"), [])
                if url.query_pairs().any(|(key, value)| {
                    key == "video" && digits(value.strip_prefix('v').unwrap_or(&value))
                }) =>
            {
                LinkKind::Vod
            }
            (Some("www.twitchtracker.com" | "twitchtracker.com"), [channel, "streams", id])
                if token(channel) && digits(id) =>
            {
                LinkKind::Vod
            }
            (Some("clips.twitch.tv"), [slug]) if token(slug) => LinkKind::Clip,
            (Some("www.twitch.tv" | "twitch.tv" | "m.twitch.tv"), [channel, "clip", slug])
                if token(channel) && token(slug) =>
            {
                LinkKind::Clip
            }
            _ => return Err(invalid()),
        };
        let canonical_tracker = match (url.host_str(), parts.as_slice()) {
            (Some("www.twitchtracker.com" | "twitchtracker.com"), [channel, "streams", id]) => {
                Some(format!("https://twitchtracker.com/{channel}/streams/{id}"))
            }
            _ => None,
        };
        Ok(Self {
            address: address.to_owned(),
            kind,
            canonical_tracker,
        })
    }

    pub fn kind(&self) -> LinkKind {
        self.kind
    }
    pub fn as_str(&self) -> &str {
        &self.address
    }

    pub(crate) fn engine_arg(&self) -> &str {
        self.canonical_tracker.as_deref().unwrap_or(&self.address)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Format {
    pub id: String,
    pub resolution: Option<String>,
    pub fps: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProblemKind {
    Engine,
    Link,
    Listing,
    Unavailable,
    Download,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Problem {
    pub kind: ProblemKind,
    pub detail: String,
}

impl Problem {
    pub(crate) fn new(kind: ProblemKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail)
    }
}
impl std::error::Error for Problem {}

#[derive(Clone, Debug)]
pub struct Engine {
    executable: PathBuf,
    prefix: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
}

impl Engine {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            prefix: Vec::new(),
            env: Vec::new(),
        }
    }

    /// Use a launcher with fixed arguments (for example, mise selecting a Node runtime).
    pub fn with_prefix(mut self, prefix: impl IntoIterator<Item = OsString>) -> Self {
        self.prefix = prefix.into_iter().collect();
        self
    }

    /// Sets a process-local environment variable without changing the session.
    pub fn with_env(mut self, name: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((name.into(), value.into()));
        self
    }

    pub fn verify(&self) -> Result<String, Problem> {
        self.verify_inner(None)
    }

    /// Verifies the engine, stopping the probe if the desktop is closing.
    pub fn verify_until_cancelled(&self, stop: &AtomicBool) -> Result<String, Problem> {
        self.verify_inner(Some(stop))
    }

    fn verify_inner(&self, stop: Option<&AtomicBool>) -> Result<String, Problem> {
        let result = crate::probe::output(self.command().arg("--version"), stop)
            .map_err(|e| self.launch_error(e))?;
        let stdout = String::from_utf8_lossy(&result.stdout);
        let version = stdout.trim();
        if let Some(problem) = diagnostic(&result, ProblemKind::Engine) {
            return Err(Problem::new(ProblemKind::Engine, problem.detail));
        }
        if version
            .split('.')
            .take(3)
            .filter(|part| part.as_bytes().first().is_some_and(u8::is_ascii_digit))
            .count()
            != 3
            || version.contains(char::is_whitespace)
        {
            return Err(Problem::new(
                ProblemKind::Engine,
                format!("Unexpected twitch-dlp version response: {version:?}"),
            ));
        }
        Ok(version.to_owned())
    }

    /// VOD assembly needs FFmpeg even though clip downloads and format lookup do not.
    pub fn verify_vod_support(&self) -> Result<(), Problem> {
        self.verify_vod_support_inner(None)
    }

    /// Verifies FFmpeg, stopping the probe if the desktop is closing.
    pub fn verify_vod_support_until_cancelled(&self, stop: &AtomicBool) -> Result<(), Problem> {
        self.verify_vod_support_inner(Some(stop))
    }

    fn verify_vod_support_inner(&self, stop: Option<&AtomicBool>) -> Result<(), Problem> {
        let result = crate::probe::output(Command::new("ffmpeg").arg("-version"), stop).map_err(
            |error| {
                Problem::new(
                    ProblemKind::Engine,
                    format!("FFmpeg is required to assemble VODs: {error}"),
                )
            },
        )?;
        if !result.status.success() {
            return Err(Problem::new(
                ProblemKind::Engine,
                format!(
                    "FFmpeg could not start successfully: {}",
                    String::from_utf8_lossy(&result.stderr).trim()
                ),
            ));
        }
        Ok(())
    }

    pub fn formats(&self, link: &Link) -> Result<Vec<Format>, Problem> {
        self.formats_inner(link, None)
    }

    /// Looks up formats, stopping the probe if the desktop is closing.
    pub fn formats_until_cancelled(
        &self,
        link: &Link,
        stop: &AtomicBool,
    ) -> Result<Vec<Format>, Problem> {
        self.formats_inner(link, Some(stop))
    }

    fn formats_inner(
        &self,
        link: &Link,
        stop: Option<&AtomicBool>,
    ) -> Result<Vec<Format>, Problem> {
        let result = crate::probe::output(self.command().args([link.engine_arg(), "-F"]), stop)
            .map_err(|e| self.launch_error(e))?;
        if let Some(problem) = diagnostic(&result, ProblemKind::Listing) {
            return Err(problem);
        }
        let formats = parse_formats(&String::from_utf8_lossy(&result.stdout));
        if formats.is_empty() {
            return Err(Problem::new(
                ProblemKind::Listing,
                "twitch-dlp did not report any playable formats.",
            ));
        }
        Ok(formats)
    }

    pub(crate) fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .args(&self.prefix)
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .env("NO_COLOR", "1")
            .env_remove("FORCE_COLOR");
        command
    }

    pub(crate) fn launch_error(&self, error: io::Error) -> Problem {
        Problem::new(
            ProblemKind::Engine,
            format!("Could not start {}: {error}", self.executable.display()),
        )
    }
}

pub(crate) fn terminal_diagnostic(line: &str, fallback: ProblemKind) -> Option<Problem> {
    let line = line.trim();
    let lower = line.to_ascii_lowercase();
    let error = lower.starts_with("error:");
    if lower == "error: wrong link" {
        return Some(Problem::new(
            ProblemKind::Link,
            "twitch-dlp did not recognize this link.",
        ));
    }
    if lower.starts_with("this video might be private.")
        || (error
            && (lower.contains("clip not found")
                || lower.contains("video not found")
                || lower.contains("video is unavailable")
                || lower.contains("video does not exist")
                || ((lower.starts_with("error: stream ") || lower.starts_with("error: channel "))
                    && lower.ends_with(" not found"))))
    {
        return Some(Problem::new(
            ProblemKind::Unavailable,
            "This media is unavailable to twitch-dlp.",
        ));
    }
    if lower.starts_with("mise error") || (error && lower.contains("ffmpeg is not installed")) {
        return Some(Problem::new(ProblemKind::Engine, line));
    }
    error.then(|| Problem::new(fallback, line))
}

fn diagnostic(output: &Output, fallback: ProblemKind) -> Option<Problem> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    stderr
        .lines()
        .chain(stdout.lines())
        .find_map(|line| terminal_diagnostic(line, fallback))
        .or_else(|| {
            (!output.status.success()).then(|| {
                let detail = stderr.trim();
                let kind = if output
                    .status
                    .code()
                    .is_some_and(|code| matches!(code, 126 | 127))
                {
                    ProblemKind::Engine
                } else {
                    fallback
                };
                Problem::new(
                    kind,
                    if detail.is_empty() {
                        format!("twitch-dlp ended with {}.", output.status)
                    } else {
                        detail.to_owned()
                    },
                )
            })
        })
}

fn parse_formats(output: &str) -> Vec<Format> {
    let mut header = Vec::new();
    let mut formats: Vec<Format> = Vec::new();
    for line in output
        .lines()
        .filter(|line| line.trim_start().starts_with('│'))
    {
        let cells: Vec<_> = line
            .trim()
            .trim_matches('│')
            .split('│')
            .map(str::trim)
            .collect();
        if cells.first() == Some(&"(index)") && cells.contains(&"format_id") {
            header = cells;
            continue;
        }
        if header.is_empty()
            || !cells
                .first()
                .is_some_and(|value| value.parse::<usize>().is_ok())
        {
            continue;
        }
        let get = |column| {
            header
                .iter()
                .position(|name| *name == column)
                .and_then(|index| cells.get(index))
                .copied()
        };
        if get("source") == Some("null") {
            continue;
        }
        let value = |column| {
            get(column)
                .map(|v| v.trim_matches(['\'', '"']))
                .filter(|v| !matches!(*v, "" | "null" | "undefined" | "unknown"))
        };
        let Some(id) = value("format_id") else {
            continue;
        };
        if !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
            || formats.iter().any(|format| format.id == id)
        {
            continue;
        }
        formats.push(Format {
            id: id.to_owned(),
            resolution: value("resolution").map(str::to_owned),
            fps: value("fps").map(str::to_owned),
        });
    }
    formats
}
