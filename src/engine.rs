use std::{
    collections::HashSet,
    ffi::OsString,
    fmt, io,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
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
    canonical: Option<String>,
    live: bool,
}

impl Link {
    pub fn parse(address: &str) -> Result<Self, Problem> {
        let invalid = || {
            Problem::new(
                ProblemKind::Link,
                "Enter a Twitch channel, VOD or clip URL, or a TwitchTracker stream URL.",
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
        let mut live = false;
        let kind = match (url.host_str(), parts.as_slice()) {
            (Some("www.twitch.tv" | "twitch.tv" | "m.twitch.tv" | "go.twitch.tv"), [channel])
                if is_channel(channel) =>
            {
                live = true;
                LinkKind::Vod
            }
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
        let canonical = match (url.host_str(), parts.as_slice()) {
            (_, [channel]) if live => {
                Some(format!("https://www.twitch.tv/{}", channel.to_ascii_lowercase()))
            }
            (Some("www.twitchtracker.com" | "twitchtracker.com"), [channel, "streams", id]) => {
                Some(format!("https://twitchtracker.com/{channel}/streams/{id}"))
            }
            _ => None,
        };
        Ok(Self {
            address: address.to_owned(),
            kind,
            canonical,
            live,
        })
    }

    pub fn kind(&self) -> LinkKind {
        self.kind
    }
    pub fn as_str(&self) -> &str {
        &self.address
    }

    /// Channel URLs use the growing VOD playlist, not a Streamlink capture.
    pub fn is_live(&self) -> bool {
        self.live
    }

    pub(crate) fn channel_url(&self) -> Option<&str> {
        self.canonical.as_deref().filter(|_| self.is_live())
    }

    pub(crate) fn add_to(&self, command: &mut Command) {
        command.arg(self.canonical.as_deref().unwrap_or(&self.address));
        if self.is_live() {
            command.arg("--live-from-start");
        }
    }
}

fn is_channel(name: &str) -> bool {
    const RESERVED: &[&str] = &[
        "about", "activate", "bits", "broadcast", "channel", "chat", "clip", "clips",
        "collections", "creatorcamp", "dashboard", "directory", "downloads", "drops",
        "embed", "following", "friends", "gaming", "home", "inventory", "jobs", "login",
        "logout", "messages", "moderator", "p", "partners", "payments", "popout", "prime",
        "products", "search", "settings", "signup", "store", "subscriptions", "teams",
        "turbo", "videos", "wallet",
    ];
    (1..=25).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !RESERVED.contains(&name.to_ascii_lowercase().as_str())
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
    extra: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
}

impl Engine {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            prefix: Vec::new(),
            extra: Vec::new(),
            env: Vec::new(),
        }
    }

    /// Use a launcher with fixed arguments (for example, mise selecting a Node runtime).
    pub fn with_prefix(mut self, prefix: impl IntoIterator<Item = OsString>) -> Self {
        self.prefix = prefix.into_iter().collect();
        self
    }

    /// Engine options appended after the launcher and before the link.
    pub fn with_extra_args(mut self, args: impl IntoIterator<Item = OsString>) -> Self {
        self.extra = args.into_iter().collect();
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
        let result = crate::probe::output(self.command_base().arg("--version"), stop)
            .map_err(|e| self.launch_error(e))?;
        Self::version(&result)
    }

    /// Checks the unconfigured engine first. If its mise shim reports a Node
    /// provider mismatch, replace this launcher only after verifying a local
    /// provider. The optional success value is its exact Node version; the
    /// error flag distinguishes a blocked recovery from an ordinary failure.
    pub fn verify_startup_until_cancelled(
        &mut self,
        stop: &AtomicBool,
    ) -> Result<(String, Option<String>), (Problem, bool)> {
        let output = crate::probe::output(self.command_base().arg("--version"), Some(stop))
            .map_err(|error| (self.launch_error(error), false))?;
        let problem = match Self::version(&output) {
            Ok(version) => return Ok((version, None)),
            Err(problem) => problem,
        };
        let Some(providers) = mise_node_providers(&output, &problem.detail) else {
            return Err((problem, false));
        };
        match self.recover_mise_node(providers, stop) {
            Some((engine, version, node)) => {
                *self = engine;
                Ok((version, Some(node)))
            }
            None => Err((problem, true)),
        }
    }

    fn recover_mise_node(
        &self,
        providers: Vec<([u64; 3], &str)>,
        stop: &AtomicBool,
    ) -> Option<(Self, String, String)> {
        if providers.is_empty() {
            return None;
        }
        // One budget for discovery and every candidate, not one per process.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut mise = Self::new("mise");
        mise.env.clone_from(&self.env);
        let mise = mise
            .with_env("MISE_AUTO_INSTALL", "false")
            .with_env("MISE_EXEC_AUTO_INSTALL", "false")
            .with_env("MISE_OFFLINE", "true");
        let installed = crate::probe::output_until(
            mise.command()
                .args(["ls", "--installed", "--no-header", "node"]),
            stop,
            Some(deadline),
        )
        .ok()?;
        if !installed.status.success() {
            return None;
        }
        let installed = std::str::from_utf8(&installed.stdout).ok()?;
        let installed: HashSet<_> = installed
            .lines()
            .filter_map(|line| {
                let mut columns = line.split_ascii_whitespace();
                (columns.next()? == "node")
                    .then(|| columns.next())
                    .flatten()
            })
            .collect();
        for (_, node) in providers {
            if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
                return None;
            }
            if !installed.contains(node) {
                continue;
            }
            let Ok(path) = crate::probe::output_until(
                mise.command()
                    .args(["which", &format!("--tool=node@{node}"), "twitch-dlp"]),
                stop,
                Some(deadline),
            ) else {
                continue;
            };
            if !path.status.success() {
                continue;
            }
            let Ok(path) = std::str::from_utf8(&path.stdout) else {
                continue;
            };
            let path = path.trim_end_matches(['\r', '\n']);
            let executable = std::path::Path::new(path);
            if path.contains(char::is_control)
                || !executable.is_absolute()
                || executable.file_name().and_then(|name| name.to_str()) != Some("twitch-dlp")
            {
                continue;
            }
            let engine = mise
                .clone()
                .with_prefix(["exec", &format!("node@{node}"), "--", path].map(OsString::from));
            let Ok(output) =
                crate::probe::output_until(engine.command().arg("--version"), stop, Some(deadline))
            else {
                continue;
            };
            if let Ok(version) = Self::version(&output) {
                return Some((engine, version, node.to_owned()));
            }
        }
        None
    }

    fn version(result: &Output) -> Result<String, Problem> {
        let stdout = String::from_utf8_lossy(&result.stdout);
        let version = stdout.trim();
        if let Some(problem) = diagnostic(result, ProblemKind::Engine) {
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
        let result = crate::probe::output(
            Command::new("ffmpeg")
                .envs(self.env.iter().map(|(name, value)| (name, value)))
                .arg("-version"),
            stop,
        )
        .map_err(|error| {
            Problem::new(
                ProblemKind::Engine,
                format!("FFmpeg is required to assemble VODs: {error}"),
            )
        })?;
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
        let mut command = self.command();
        link.add_to(&mut command);
        let command = command.arg("-F");
        let mut result = crate::probe::output(command, stop)
            .map_err(|e| self.launch_error(e))?;
        let mut problem = diagnostic(&result, ProblemKind::Listing);
        // Chromium's one-shot DevTools endpoint can lose its startup race.
        // Give that fallback one fresh attempt; ordinary engine errors are not retried.
        if problem.as_ref().is_some_and(|p| transient_browser(&p.detail))
            && !stop.is_some_and(|s| s.load(std::sync::atomic::Ordering::Acquire))
        {
            let mut retry = self.command();
            link.add_to(&mut retry);
            result = crate::probe::output(retry.arg("-F"), stop)
                .map_err(|e| self.launch_error(e))?;
            problem = diagnostic(&result, ProblemKind::Listing);
        }
        if let Some(problem) = problem {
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

    /// Optional public title, streamer, date and duration (seconds), in that order.
    /// Empty fields denote missing values. Never forward the full URL to Node.
    pub fn metadata_fields_until_cancelled(
        &self,
        link: &Link,
        stop: &AtomicBool,
    ) -> Option<[String; 4]> {
        let url = Url::parse(link.as_str()).ok()?;
        let last = url.path().trim_end_matches('/').rsplit('/').next()?;
        let (kind, id) = if link.is_live() {
            ("user", last.to_ascii_lowercase())
        } else if link.kind() == LinkKind::Clip {
            ("clip", last.to_owned())
        } else if url.host_str() == Some("player.twitch.tv") {
            let id = url.query_pairs().find_map(|(key, value)| {
                let id = value.strip_prefix('v').unwrap_or(&value);
                (key == "video" && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| id.to_owned())
            })?;
            ("video", id)
        } else if matches!(url.host_str(), Some("twitchtracker.com" | "www.twitchtracker.com")) {
            let channel = url.path_segments()?.next()?.to_ascii_lowercase();
            ("tracker", format!("{channel}/{last}"))
        } else {
            ("video", last.strip_prefix('v').unwrap_or(last).to_owned())
        };

        let mut node = self.clone();
        if let [exec, version, separator, program] = node.prefix.as_mut_slice()
            && exec == "exec" && version.to_str()?.starts_with("node@") && separator == "--"
        {
            *program = "node".into();
        } else {
            node.executable = "node".into();
            node.prefix.clear();
        }
        node.extra.clear();
        let result = crate::probe::output_until(
            node.command().args(["-e", include_str!("metadata.js"), "--", kind, &id]),
            stop,
            Some(Instant::now() + Duration::from_secs(5)),
        ).ok()?;
        if !result.status.success() {
            return None;
        }
        let output = std::str::from_utf8(&result.stdout).ok()?;
        output.split('\0').map(str::to_owned).collect::<Vec<_>>().try_into().ok()
    }

    fn command_base(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .args(&self.prefix)
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .env("NO_COLOR", "1")
            .env_remove("FORCE_COLOR");
        command
    }

    pub(crate) fn command(&self) -> Command {
        let mut command = self.command_base();
        command.args(&self.extra);
        command
    }

    pub(crate) fn launch_error(&self, error: io::Error) -> Problem {
        Problem::new(
            ProblemKind::Engine,
            format!("Could not start {}: {error}", self.executable.display()),
        )
    }
}

fn exact_node(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.split('.');
    let mut number = [0; 3];
    for value in &mut number {
        let part = parts.next()?;
        if part.is_empty()
            || !part.bytes().all(|byte| byte.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        *value = part.parse().ok()?;
    }
    parts.next().is_none().then_some(number)
}

fn mise_node_providers<'a>(output: &'a Output, detail: &str) -> Option<Vec<([u64; 3], &'a str)>> {
    if output.status.success() {
        return None;
    }
    let active =
        detail.strip_prefix("mise ERROR twitch-dlp is not provided by the active node@")?;
    let active = active
        .split_once(" (set by ")
        .map_or(active, |(active, _)| active);
    exact_node(active)?;
    let mut providers = Vec::new();
    for stream in [&output.stderr, &output.stdout] {
        let Ok(stream) = std::str::from_utf8(stream) else {
            continue;
        };
        let mut lines = stream.lines().map(|line| {
            let line = line.trim();
            line.strip_prefix("mise ERROR ").unwrap_or(line).trim()
        });
        if let Some(list) = lines.find_map(|line| line.strip_prefix("twitch-dlp is provided by:")) {
            let tokens = |line: &'a str| {
                line.split(|c: char| c.is_ascii_whitespace() || c == ',')
                    .filter_map(|token| token.strip_prefix("node@"))
                    .filter(|node| *node != active)
                    .filter_map(|node| exact_node(node).map(|number| (number, node)))
            };
            providers.extend(tokens(list));
            for line in lines {
                let line = line.strip_prefix("- ").unwrap_or(line);
                if !line.starts_with("node@") {
                    break;
                }
                providers.extend(tokens(line));
            }
        }
    }
    // Prefer the newest exact local version, independent of output order.
    providers.sort_unstable_by(|left, right| right.0.cmp(&left.0));
    providers.dedup();
    Some(providers)
}

pub(crate) fn terminal_diagnostic(line: &str, fallback: ProblemKind) -> Option<Problem> {
    let line = line.trim();
    let lower = line.to_ascii_lowercase();
    let error = lower.starts_with("error:");
    if matches!(
        line,
        "[download] The channel is not currently live" | "[live-from-start] Cannot find the playlist"
    ) {
        return Some(Problem::new(ProblemKind::Unavailable, line));
    }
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

fn transient_browser(detail: &str) -> bool {
    let detail = detail.to_ascii_lowercase();
    detail.contains("[webbrowser]") || (detail.contains("chrom") && detail.contains("fail"))
}

struct ParsedFormat {
    format: Format,
    source: bool,
    audio_only: bool,
    bitrate: u64,
}

fn parse_formats(output: &str) -> Vec<Format> {
    let mut header = Vec::new();
    let mut parsed: Vec<ParsedFormat> = Vec::new();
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
            || parsed.iter().any(|format| format.format.id == id)
        {
            continue;
        }
        let bitrate = value("total_bitrate").and_then(|v| {
            let (number, multiplier) = match v.as_bytes().last().copied() {
                Some(b'k' | b'K') => (&v[..v.len()-1], 1_000),
                Some(b'm' | b'M') => (&v[..v.len()-1], 1_000_000),
                _ => (v, 1),
            };
            let number = number.parse::<f64>().ok()?;
            (number.is_finite() && number > 0.0).then_some((number * multiplier as f64) as u64)
        }).unwrap_or(0);
        // The table's source column marks the original stream, not whether a
        // transcode is playable. Twitch returns null for every other quality.
        let source = get("source").is_some_and(|s| !matches!(s.trim_matches(['\'', '"']), "" | "null" | "false"));
        let audio_only = id.eq_ignore_ascii_case("audio_only") || get("resolution").is_some_and(|r| r.to_ascii_lowercase().contains("audio"));
        parsed.push(ParsedFormat {
            format: Format {
                id: id.to_owned(),
                resolution: value("resolution").map(str::to_owned),
                fps: value("fps").map(str::to_owned),
            },
            source,
            audio_only,
            bitrate,
        });
    }
    parsed.sort_by(|a, b| b.source.cmp(&a.source).then(a.audio_only.cmp(&b.audio_only)).then(b.bitrate.cmp(&a.bitrate)));
    parsed.into_iter().map(|entry| entry.format).collect()
}
