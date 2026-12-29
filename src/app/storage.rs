//! Inert preferences and job descriptions; never execute restored settings or
//! trust paths from storage as staging directories.

use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use twitch_dlp_ui::Link;
use url::Url;

const VERSION: &str = "twitch-dlp-ui/4";
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_RECORDS: usize = 10_000;
const MAX_FIELD: usize = 16 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    pub quality: String,
    pub destination: String,
    pub executable: String,
    pub node: String,
    pub name_template: String,
    pub browser_headless: bool,
    pub browser_executable: String,
    pub browser_timeout: u32,
    pub browser_port: u16,
    pub records: Vec<Record>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            quality: String::new(), destination: String::new(), executable: String::new(), node: String::new(),
            name_template: String::new(), browser_headless: false, browser_executable: String::new(),
            browser_timeout: 10, browser_port: 9222, records: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Record {
    pub link: String,
    pub format: String,
    pub start: Option<String>,
    pub end: Option<String>,
    pub rate: Option<u32>,
    pub destination: String,
    pub file: Option<String>,
    pub state: String,
    pub live_minutes: Option<u32>,
    pub downloader: String,
    pub audio_policy: String,
    pub keep_fragments: bool,
    pub staging: Option<String>,
    pub stem: Option<String>,
    pub wait_minutes: Option<u32>,
}

impl Record {
    fn validate_options(&self) -> io::Result<()> {
        // Empty names retain the legacy defaults: fetch and auto.
        if !matches!(self.downloader.as_str(), "" | "fetch" | "curl" | "aria2c")
            || !matches!(
                self.audio_policy.as_str(),
                "" | "auto" | "quality" | "any" | "same_format" | "off"
            )
        {
            return Err(invalid());
        }
        if let Some(name) = &self.staging
            && (name.is_empty() || name.len() > 200 || name.starts_with('.')
                || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
        { return Err(invalid()); }
        if let Some(stem) = &self.stem
            && (stem.is_empty() || stem.len() > 720 || stem.trim() != stem
                || stem == "." || stem == ".." || stem.ends_with('.')
                || stem.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')))
        { return Err(invalid()); }
        if self.wait_minutes.is_some_and(|m| !(1..=1440).contains(&m)) { return Err(invalid()); }
        Ok(())
    }
}

/// No working-directory fallback if neither absolute user path is available.
pub fn directory() -> Option<PathBuf> {
    let absolute = |key| {
        env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute("XDG_STATE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local/state")))
        .map(|state| state.join("twitch-dlp-ui"))
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid or oversized session.")
}

fn check_directory(dir: &Path) -> io::Result<()> {
    let info = fs::symlink_metadata(dir)?;
    // SAFETY: geteuid has no arguments or preconditions.
    if !info.is_dir() || info.mode() & 0o022 != 0 || info.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Unsafe session directory.",
        ));
    }
    Ok(())
}

// Queries can carry credentials. The player URL alone needs a query for identity.
fn public_link(value: &str) -> io::Result<String> {
    if value.len() > MAX_FIELD {
        return Err(invalid());
    }
    let link = Link::parse(value).map_err(|_| invalid())?;
    let mut url = Url::parse(link.as_str()).map_err(|_| invalid())?;
    url.set_fragment(None);
    let video = (url.host_str() == Some("player.twitch.tv"))
        .then(|| {
            url.query_pairs()
                .find(|(key, value)| {
                    let id = value.strip_prefix('v').unwrap_or(value);
                    key == "video" && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
                })
                .map(|(_, value)| value.into_owned())
                .ok_or_else(invalid)
        })
        .transpose()?;
    url.set_query(None);
    if let Some(video) = video {
        url.query_pairs_mut().append_pair("video", &video);
    }
    Ok(url.into())
}

/// A missing snapshot is a first launch. Other errors should be surfaced, not
/// silently replaced by an empty snapshot. All restored fields are untrusted.
pub fn load(dir: &Path) -> io::Result<Session> {
    let opened = check_directory(dir).and_then(|()| {
        File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join("session"))
    });
    let file = match opened {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Session::default()),
        other => other?,
    };
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    let mut data = String::new();
    file.take(MAX_BYTES as u64 + 1).read_to_string(&mut data)?;
    if data.len() > MAX_BYTES || !data.ends_with('\0') {
        return Err(invalid());
    }
    let mut fields = data.split_terminator('\0');
    let mut next = || {
        fields
            .next()
            .filter(|s| s.len() <= MAX_FIELD)
            .ok_or_else(invalid)
    };
    let optional = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    let version = next()?;
    let has_options = match version {
        "twitch-dlp-ui/1" => false,
        "twitch-dlp-ui/2" | "twitch-dlp-ui/3" | VERSION => true,
        _ => return Err(invalid()),
    };
    let mut session = Session {
        quality: next()?.into(),
        destination: next()?.into(),
        executable: next()?.into(),
        node: next()?.into(),
        name_template: if matches!(version, "twitch-dlp-ui/3" | VERSION) { next()?.into() } else { String::new() },
        ..Session::default()
    };
    if version == VERSION {
        session.browser_headless = next()?.parse().map_err(|_| invalid())?;
        session.browser_executable = next()?.into();
        session.browser_timeout = next()?.parse().map_err(|_| invalid())?;
        session.browser_port = next()?.parse().map_err(|_| invalid())?;
        if !(1..=120).contains(&session.browser_timeout) || !(1024..=65535).contains(&session.browser_port)
            || session.browser_executable.contains(char::is_control) || session.browser_executable.len() > MAX_FIELD
        { return Err(invalid()); }
    }
    let count: usize = next()?.parse().map_err(|_| invalid())?;
    if count > MAX_RECORDS {
        return Err(invalid());
    }
    for _ in 0..count {
        let mut record = Record {
            link: public_link(next()?)?,
            format: next()?.into(),
            start: optional(next()?),
            end: optional(next()?),
            rate: match next()? {
                "" => None,
                rate => Some(rate.parse().map_err(|_| invalid())?),
            },
            destination: next()?.into(),
            file: optional(next()?),
            state: next()?.into(),
            ..Record::default()
        };
        if has_options {
            record.live_minutes = match next()? {
                "" => None,
                minutes => Some(minutes.parse().map_err(|_| invalid())?),
            };
            record.downloader = next()?.into();
            record.audio_policy = next()?.into();
            record.keep_fragments = next()?.parse().map_err(|_| invalid())?;
            record.validate_options()?;
        }
        if matches!(version, "twitch-dlp-ui/3" | VERSION) {
            record.staging = optional(next()?);
            record.stem = optional(next()?);
            record.wait_minutes = optional(next()?).map(|m| m.parse()).transpose().map_err(|_| invalid())?;
            record.validate_options()?;
        }
        session.records.push(record);
    }
    if fields.next().is_some() {
        return Err(invalid());
    }
    Ok(session)
}

// NUL cannot occur in paths or process arguments. Empty optional fields mean None.
fn encode(session: &Session) -> io::Result<String> {
    if session.records.len() > MAX_RECORDS
        || !(1..=120).contains(&session.browser_timeout)
        || !(1024..=65535).contains(&session.browser_port)
        || session.browser_executable.contains(char::is_control)
    {
        return Err(invalid());
    }
    let mut data = String::new();
    let mut field = |value: &str| {
        if value.len() > MAX_FIELD || value.contains('\0') || data.len() + value.len() >= MAX_BYTES {
            return Err(invalid());
        }
        data.push_str(value);
        data.push('\0');
        Ok(())
    };
    field(VERSION)?;
    field(&session.quality)?;
    field(&session.destination)?;
    field(&session.executable)?;
    field(&session.node)?;
    field(&session.name_template)?;
    field(if session.browser_headless { "true" } else { "false" })?;
    field(&session.browser_executable)?;
    field(&session.browser_timeout.to_string())?;
    field(&session.browser_port.to_string())?;
    field(&session.records.len().to_string())?;
    for record in &session.records {
        field(&public_link(&record.link)?)?;
        field(&record.format)?;
        field(record.start.as_deref().unwrap_or_default())?;
        field(record.end.as_deref().unwrap_or_default())?;
        field(&record.rate.map(|r| r.to_string()).unwrap_or_default())?;
        field(&record.destination)?;
        field(record.file.as_deref().unwrap_or_default())?;
        field(&record.state)?;
        record.validate_options()?;
        field(&record.live_minutes.map(|m| m.to_string()).unwrap_or_default())?;
        field(&record.downloader)?;
        field(&record.audio_policy)?;
        field(if record.keep_fragments { "true" } else { "false" })?;
        field(record.staging.as_deref().unwrap_or_default())?;
        field(record.stem.as_deref().unwrap_or_default())?;
        field(&record.wait_minutes.map(|m| m.to_string()).unwrap_or_default())?;
    }
    Ok(data)
}

/// Atomically replace the snapshot. Only the app's own temporary file is cleaned up.
pub fn save(dir: &Path, session: &Session) -> io::Result<()> {
    let data = encode(session)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    check_directory(dir)?;
    for attempt in 0..100 {
        let temp = dir.join(format!(".session-{}-{attempt}", std::process::id()));
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
        {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            result => result?,
        };
        let result = file
            .write_all(data.as_bytes())
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temp, dir.join("session")));
        if let Err(error) = result {
            let _ = fs::remove_file(temp);
            return Err(error);
        }
        return File::open(dir)?.sync_all();
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Session temporary files busy.",
    ))
}
