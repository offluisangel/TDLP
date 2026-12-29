//! External engine settings and the command line the app is started with.
//!
//! The app never installs anything or changes global Node settings. An implicit
//! startup default can recover from a mise Node provider mismatch in this session.

use std::{ffi::OsString, path::PathBuf};

use twitch_dlp_ui::Engine;

/// Environment variable that overrides the engine executable for local checks.
pub const ENGINE_ENV: &str = "TWITCH_DLP_UI_ENGINE";
/// Command line switch that overrides both the environment and the default.
pub const ENGINE_ARG: &str = "--engine";

const DEFAULT_EXECUTABLE: &str = "twitch-dlp";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EngineSettings {
    /// Path or command name of the external `twitch-dlp`.
    pub executable: String,
    /// Optional Node version selected through an existing `mise` installation.
    pub node: String,
    implicit_default: bool,
}

impl EngineSettings {
    pub fn new(executable: impl Into<String>) -> Self {
        Self {
            executable: executable.into(),
            node: String::new(),
            implicit_default: false,
        }
    }

    pub fn allows_startup_fallback(&self) -> bool {
        self.implicit_default
            && self.executable == DEFAULT_EXECUTABLE
            && self.node.trim().is_empty()
    }

    /// Explains why a pinned Node version cannot be used, if it cannot.
    pub fn node_problem(&self) -> Option<String> {
        let node = self.node.trim();
        let safe = node
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
        (!node.is_empty() && !safe).then(|| {
            "The Node version may contain only letters, numbers, periods, hyphens, and underscores."
                .to_owned()
        })
    }

    /// Program and leading arguments that run the engine.
    pub fn launch(&self) -> Option<(String, Vec<String>)> {
        let executable = self.executable.trim();
        if executable.is_empty() {
            return None;
        }
        let resolved;
        let executable = if executable.contains('/') {
            resolved = std::path::absolute(executable).ok()?;
            resolved.to_str()?
        } else {
            executable
        };
        let node = self.node.trim();
        if !node.is_empty() && self.node_problem().is_some() {
            return None;
        }
        if node.is_empty() {
            return Some((executable.to_owned(), Vec::new()));
        }
        // `mise exec node@VERSION -- twitch-dlp …` pins the runtime for this
        // launch only; nothing is installed or written by the app.
        Some((
            "mise".to_owned(),
            vec![
                "exec".to_owned(),
                format!("node@{node}"),
                "--".to_owned(),
                executable.to_owned(),
            ],
        ))
    }

    pub fn engine(&self) -> Option<Engine> {
        let (program, arguments) = self.launch()?;
        let program = if program.contains('/') {
            std::path::absolute(program).ok()?
        } else {
            PathBuf::from(program)
        };
        let mut engine =
            Engine::new(program).with_prefix(arguments.into_iter().map(OsString::from));
        if !self.node.trim().is_empty() {
            engine = engine
                .with_env("MISE_EXEC_AUTO_INSTALL", "false")
                .with_env("MISE_AUTO_INSTALL", "false");
        }
        Some(engine)
    }

    /// Folder suggested on the first frame.
    pub fn default_destination() -> String {
        let root = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Downloads");
        root.display().to_string()
    }
}

/// Resolves the engine path: explicit `--engine` first, then the environment,
/// then the command name found on `PATH`.
pub fn engine_settings_from(arguments: Vec<String>, environment: Option<String>) -> EngineSettings {
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        if argument == ENGINE_ARG {
            if let Some(path) = arguments.next().filter(|path| !path.trim().is_empty()) {
                return EngineSettings::new(path);
            }
        } else if let Some(path) = argument.strip_prefix("--engine=")
            && !path.trim().is_empty()
        {
            return EngineSettings::new(path);
        }
    }
    match environment.filter(|path| !path.trim().is_empty()) {
        Some(path) => EngineSettings::new(path),
        None => EngineSettings {
            implicit_default: true,
            ..EngineSettings::new(DEFAULT_EXECUTABLE)
        },
    }
}
