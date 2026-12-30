//! Discovery and diagnostics for Streamlink's live-channel path.
use std::{
    collections::HashSet,
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

use crate::{Engine, Link, Problem, ProblemKind, probe};

const LIST_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) fn command(engine: &Engine) -> Command {
    let mut command = Command::new("streamlink");
    // Use the system tool, with the same job-local PATH as capture—not Node's launcher.
    for (key, value) in engine.command().get_envs() {
        if key == "PATH" && let Some(path) = value {
            command.env(key, path);
        }
    }
    command.arg("--no-config");
    command
}

/// List exact Twitch video selectors, stopping on cancellation or timeout.
pub fn streamlink_qualities(
    engine: &Engine,
    link: &Link,
    stop: &AtomicBool,
) -> Result<Vec<String>, Problem> {
    let Some(channel) = link.channel_url() else {
        return Err(Problem::new(ProblemKind::Link, "Choose a Twitch channel link."));
    };
    // The plain listing doesn't contain signed URLs. Streamlink also separates
    // real names from synonyms here instead of returning both as JSON keys.
    let output = probe::output_until(
        command(engine).args(["--loglevel", "none", channel]),
        stop,
        Some(Instant::now() + LIST_TIMEOUT),
    ).map_err(|error| {
        let (kind, detail) = match error.kind() {
            std::io::ErrorKind::NotFound => (ProblemKind::Engine, "Streamlink was not found on PATH."),
            std::io::ErrorKind::TimedOut => (ProblemKind::Listing, "Streamlink quality lookup timed out."),
            std::io::ErrorKind::Interrupted => (ProblemKind::Listing, "Streamlink quality lookup was cancelled."),
            _ => (ProblemKind::Listing, "Could not check qualities with Streamlink."),
        };
        Problem::new(kind, detail)
    })?;
    if !output.status.success() {
        return Err(Problem::new(ProblemKind::Listing, "Streamlink could not list qualities for this channel."));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let qualities = stdout.lines()
        .find_map(|line| line.strip_prefix("Available streams: "))
        .map(video_qualities)
        .unwrap_or_default();
    if qualities.is_empty() {
        return Err(Problem::new(ProblemKind::Listing, "Streamlink did not report any named video qualities."));
    }
    Ok(qualities)
}

fn video_qualities(list: &str) -> Vec<String> {
    let mut in_aliases = false;
    let mut seen = HashSet::new();
    list.split(|ch| match ch {
        '(' => { in_aliases = true; false }
        ')' => { in_aliases = false; false }
        ',' => !in_aliases,
        _ => false,
    })
    .filter_map(|entry| {
        let entry = entry.trim();
        let name = entry.split_once(" (").map_or(entry, |(name, _)| name);
        (video_name(name) && seen.insert(name)).then(|| name.to_owned())
    })
    .collect()
}

fn video_name(name: &str) -> bool {
    // Twitch names video by height plus an optional frame rate. The Twitch
    // plugin also emits portrait variants; Streamlink may number alternatives.
    let mut parts = name.split('_');
    let Some((height, fps)) = parts.next().and_then(|name| name.split_once('p')) else {
        return false;
    };
    let number = |s: &str| s.parse::<u16>().is_ok_and(|n| n != 0)
        && s.bytes().all(|b| b.is_ascii_digit());
    if !number(height) || !(fps.is_empty() || number(fps)) {
        return false;
    }
    let variant = parts.next();
    let alternative = if variant == Some("portrait") { parts.next() } else { variant };
    matches!(alternative, None | Some("alt" | "alt2")) && parts.next().is_none()
}

pub(crate) fn recording_diagnostic(line: &str, quality: Option<&str>, channel: &str) -> Option<Problem> {
    let line = line.trim();
    let lower = line.to_ascii_lowercase();
    if !lower.starts_with("error:") {
        return None;
    }
    if lower.starts_with("error: the specified stream(s) '")
        && lower.ends_with("' could not be found.")
        && let Some(quality) = quality
    {
        return Some(Problem::new(
            ProblemKind::Unavailable,
            format!("Streamlink could not find the selected quality ({quality})."),
        ));
    }
    // Keep the Best diagnostic stable, but use the normalized request URL:
    // arbitrary Streamlink output can contain signed URLs.
    let no_streams = lower.starts_with("error: no playable streams found");
    if no_streams && quality.is_none_or(|name| name == "best") {
        return Some(Problem::new(
            ProblemKind::Download,
            format!("error: No playable streams found on this URL: {channel}"),
        ));
    }
    let detail = if no_streams {
        "Streamlink found no playable streams for this channel."
    } else {
        "Streamlink reported a recording error."
    };
    Some(Problem::new(ProblemKind::Download, detail))
}
