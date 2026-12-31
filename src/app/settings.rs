use std::{ffi::OsString, path::PathBuf};

use twitch_dlp_ui::Engine;

pub const ENGINE_ENV: &str = "TWITCH_DLP_UI_ENGINE";
pub const ENGINE_ARG: &str = "--engine";

const DEFAULT_EXECUTABLE: &str = "twitch-dlp";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BrowserSettings {
    pub headless: bool,
    pub executable: String,
    pub timeout_seconds: String,
    pub port: String,
}

impl Default for BrowserSettings {
    fn default() -> Self {
        Self { headless: false, executable: String::new(), timeout_seconds: "10".into(), port: "9222".into() }
    }
}

impl BrowserSettings {
    pub fn timeout(&self) -> Option<u32> {
        self.timeout_seconds.trim().parse().ok().filter(|v| (1..=120).contains(v))
    }
    pub fn port_number(&self) -> Option<u16> {
        self.port.trim().parse().ok().filter(|v| (1024..=65535).contains(v))
    }
    pub fn problem(&self) -> Option<&'static str> {
        if self.timeout().is_none() { return Some("Chromium timeout must be between 1 and 120 seconds."); }
        if self.port_number().is_none() { return Some("CDP port must be between 1024 and 65535."); }
        if self.executable.contains(char::is_control) { return Some("Chromium executable contains invalid characters."); }
        None
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EngineSettings {
    pub executable: String,
    pub node: String,
    pub browser: BrowserSettings,
    implicit_default: bool,
}

impl EngineSettings {
    pub fn new(executable: impl Into<String>) -> Self {
        Self {
            executable: executable.into(),
            node: String::new(),
            browser: BrowserSettings::default(),
            implicit_default: false,
        }
    }

    pub fn allows_startup_fallback(&self) -> bool {
        self.implicit_default
            && self.executable == DEFAULT_EXECUTABLE
            && self.node.trim().is_empty()
    }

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

    pub fn launch(&self) -> Option<(String, Vec<String>)> {
        let executable = self.executable.trim();
        if executable.is_empty() {
            return None;
        }
        let node = self.node.trim();
        if !node.is_empty() && self.node_problem().is_some() {
            return None;
        }
        #[cfg(windows)]
        let (program, mut script_args) = windows_launch_target(executable, !node.is_empty())?;
        #[cfg(not(windows))]
        let (program, mut script_args) = {
            let resolved;
            let executable = if executable.contains('/') {
                resolved = std::path::absolute(executable).ok()?;
                resolved.to_str()?
            } else {
                executable
            };
            (executable.to_owned(), Vec::new())
        };
        if !node.is_empty() {
            let mut args = vec![
                "exec".to_owned(),
                format!("node@{node}"),
                "--".to_owned(),
                program,
            ];
            args.append(&mut script_args);
            return Some(("mise".to_owned(), args));
        }
        Some((program, script_args))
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
        engine = engine.with_extra_args(browser_arguments(&self.browser).into_iter().map(OsString::from));
        if !self.node.trim().is_empty() {
            engine = engine
                .with_env("MISE_EXEC_AUTO_INSTALL", "false")
                .with_env("MISE_AUTO_INSTALL", "false");
        }
        Some(engine)
    }

    pub fn default_destination() -> String {
        #[cfg(windows)]
        let profile = "USERPROFILE";
        #[cfg(not(windows))]
        let profile = "HOME";
        let root = std::env::var_os(profile)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Downloads");
        root.display().to_string()
    }
}

#[cfg(windows)]
fn windows_launch_target(executable: &str, managed_node: bool) -> Option<(String, Vec<String>)> {
    use std::{env, fs, path::Path};
    let path = Path::new(executable);
    let extension = path.extension().and_then(|value| value.to_str()).unwrap_or("");
    let script = if extension.eq_ignore_ascii_case("js") {
        Some(std::path::absolute(path).ok()?)
    } else if extension.eq_ignore_ascii_case("cmd") {
        if !path.file_name()?.to_string_lossy().eq_ignore_ascii_case("twitch-dlp.cmd") { return None; }
        twitch_dlp_script(path.parent()?)
    } else if executable.eq_ignore_ascii_case("twitch-dlp") {
        let search = env::var_os("PATH").unwrap_or_default();
        let found = env::split_paths(&search)
            .filter(|directory| directory.is_absolute())
            .find_map(|directory| twitch_dlp_script(&directory));
        found.or_else(|| env::var_os("APPDATA").map(PathBuf::from)
            .and_then(|root| twitch_dlp_script(&root.join("npm"))))
    } else {
        // Batch files would invoke cmd.exe; keep user and media arguments out
        // of the command shell. Only direct Windows executables are accepted.
        if !extension.is_empty() && !extension.eq_ignore_ascii_case("exe") {
            return None;
        }
        if executable.contains('\\') || executable.contains('/') {
            let resolved = std::path::absolute(path).ok()?;
            return Some((resolved.to_str()?.to_owned(), Vec::new()));
        }
        return Some((executable.to_owned(), Vec::new()));
    }?;
    if !fs::metadata(&script).ok()?.is_file() { return None; }
    let node = if managed_node {
        // mise will supply the selected Node version in its own tool environment.
        "node.exe".to_owned()
    } else {
        super::dependencies::windows_node(env::var_os("PATH").as_deref())?
            .into_os_string().into_string().ok()?
    };
    Some((node, vec![script.to_string_lossy().into_owned()]))
}

#[cfg(windows)]
fn twitch_dlp_script(shim_directory: &std::path::Path) -> Option<PathBuf> {
    let script = shim_directory.join("node_modules/twitch-dlp/twitch-dlp.js");
    script.is_file().then_some(script)
}

pub(crate) fn browser_arguments(browser: &BrowserSettings) -> Vec<String> {
    if browser.problem().is_some() { return Vec::new(); }
    let mut args = Vec::new();
    if browser.headless {
        args.extend(["--webbrowser-headless".into(), "yes".into()]);
    }
    if let Some(timeout) = browser.timeout().filter(|t| *t != 10) {
        args.extend(["--webbrowser-timeout".into(), timeout.to_string()]);
    }
    if let Some(port) = browser.port_number().filter(|p| *p != 9222) {
        args.extend(["--webbrowser-cdp-port".into(), port.to_string()]);
    }
    let executable = browser.executable.trim();
    if !executable.is_empty() {
        args.extend(["--webbrowser-executable".into(), executable.to_owned()]);
    }
    args
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_controls_map_to_engine_arguments_and_invalid_values_do_not() {
        assert!(browser_arguments(&BrowserSettings::default()).is_empty());
        let browser = BrowserSettings {
            headless: true, executable: "/opt/chromium".into(), timeout_seconds: "20".into(), port: "9333".into(),
        };
        assert_eq!(browser_arguments(&browser), [
            "--webbrowser-headless", "yes", "--webbrowser-timeout", "20",
            "--webbrowser-cdp-port", "9333", "--webbrowser-executable", "/opt/chromium",
        ]);
        let bad = BrowserSettings { port: "80".into(), ..BrowserSettings::default() };
        assert!(bad.problem().is_some());
        assert!(browser_arguments(&bad).is_empty());
    }
}
