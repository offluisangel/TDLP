//! twitch dlp ui — download engine integration for twitch dlp.
//!
//! [`Job::progress`] reports the fragment fraction independently from the
//! measured size, rate and estimated remaining time in [`Job::transfer`].

mod download;
mod engine;
mod probe;
mod queue;
mod streamlink;

pub use download::{AudioPolicy, Downloader, Progress, Request, Section, Transfer, filename_identifier, resolve_filename};
pub use engine::{Engine, Format, Link, LinkKind, Problem, ProblemKind};
pub use queue::{Job, JobId, JobState, Queue};
pub use streamlink::streamlink_qualities;
