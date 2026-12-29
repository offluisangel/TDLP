//! Dependency discovery and explicit, bounded install actions.
//!
//! Nothing here runs at startup. App-local twitch-dlp uses npm under the app's
//! data directory. System packages are an explicit Arch/Omarchy action through
//! pkexec; other Linux distributions receive a manual list.

use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub const TWITCH_DLP_VERSION: &str = "0.6.8";

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DependencyReport {
    pub ffmpeg: bool,
    pub streamlink: bool,
    pub curl: bool,
    pub aria2c: bool,
    pub chromium: bool,
    pub npm: Option<PathBuf>,
    pub local_twitch_dlp: Option<PathBuf>,
    pub arch_like: bool,
}

impl DependencyReport {
    /// Packages truly needed for the core VOD/archive flows. npm is included
    /// only when it is needed to obtain the isolated twitch-dlp installation.
    pub fn required_packages(&self) -> Vec<&'static str> {
        let mut packages = Vec::new();
        if !self.ffmpeg { packages.push("ffmpeg"); }
        if !self.streamlink { packages.push("streamlink"); }
        if self.local_twitch_dlp.is_none() && self.npm.is_none() { packages.push("npm"); }
        packages
    }

    pub fn optional_packages(&self) -> Vec<&'static str> {
        let mut packages = Vec::new();
        if !self.curl { packages.push("curl"); }
        if !self.aria2c { packages.push("aria2"); }
        if !self.chromium { packages.push("chromium"); }
        packages
    }
}

pub fn app_data_root() -> Option<PathBuf> {
    let absolute = |key| {
        env::var_os(key)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_DATA_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local/share")))
        .map(|root| root.join("twitch-dlp-ui/dependencies"))
}

pub fn local_engine_path(root: &Path) -> PathBuf {
    root.join("twitch-dlp/node_modules/.bin/twitch-dlp")
}

fn executable_names(name: &str) -> &'static [&'static str] {
    match name {
        "chromium" => &["chromium", "chromium-browser", "google-chrome", "google-chrome-stable"],
        _ => &[],
    }
}

fn find_named(names: &[&str], path_env: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path_env = path_env?;
    for name in names {
        for directory in env::split_paths(path_env) {
            if !directory.is_absolute() { continue; }
            let candidate = directory.join(name);
            let Ok(metadata) = fs::metadata(&candidate) else { continue };
            use std::os::unix::fs::PermissionsExt;
            if metadata.is_file() && metadata.permissions().mode() & 0o111 != 0 {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn report() -> DependencyReport {
    report_from(
        env::var_os("PATH").as_deref(),
        app_data_root().as_deref(),
        Path::new("/etc/os-release"),
    )
}

pub fn report_from(path_env: Option<&std::ffi::OsStr>, root: Option<&Path>, os_release: &Path) -> DependencyReport {
    let has = |name: &str| find_named(&[name], path_env).is_some();
    let local = root.map(local_engine_path).filter(|path| path.is_file());
    let release = fs::read_to_string(os_release).unwrap_or_default();
    DependencyReport {
        ffmpeg: has("ffmpeg"),
        streamlink: has("streamlink"),
        curl: has("curl"),
        aria2c: has("aria2c"),
        chromium: find_named(executable_names("chromium"), path_env).is_some(),
        npm: find_named(&["npm"], path_env),
        local_twitch_dlp: local,
        arch_like: is_arch_like(&release),
    }
}

pub fn is_arch_like(os_release: &str) -> bool {
    os_release.lines().any(|line| {
        let Some((key, value)) = line.split_once('=') else { return false };
        matches!(key.trim(), "ID" | "ID_LIKE")
            && value.trim_matches('"').split_whitespace().any(|id| id == "arch")
    })
}

pub fn system_install_command(packages: &[&str], arch_like: bool) -> Result<Vec<String>, String> {
    if packages.is_empty() {
        return Err("Nothing to install.".into());
    }
    if !arch_like {
        return Err(format!(
            "Automatic package installation is currently supported on Arch and Omarchy only. Install with your package manager: {}.",
            packages.join(" ")
        ));
    }
    let mut command = vec!["pkexec".into(), "pacman".into(), "-S".into(), "--needed".into(), "--noconfirm".into()];
    command.extend(packages.iter().map(|p| p.to_string()));
    Ok(command)
}

pub fn local_install_command(root: &Path) -> Vec<OsString> {
    vec![
        "install".into(),
        "--prefix".into(),
        root.join("twitch-dlp").into_os_string(),
        "--no-audit".into(),
        "--no-fund".into(),
        "--ignore-scripts".into(),
        "--save-exact".into(),
        format!("twitch-dlp@{TWITCH_DLP_VERSION}").into(),
    ]
}

fn output_summary(output: &std::process::Output) -> String {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    text.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("Installer failed.").trim().chars().take(600).collect()
}

pub fn install_local_twitch_dlp(npm: &Path, root: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(root).map_err(|e| format!("Could not create app dependency data: {e}"))?;
    let args = local_install_command(root);
    let output = Command::new(npm).args(&args).output()
        .map_err(|e| format!("Could not start npm: {e}"))?;
    if !output.status.success() {
        return Err(output_summary(&output));
    }
    let engine = local_engine_path(root);
    if !engine.is_file() {
        return Err("npm finished without creating twitch-dlp. The isolated installation is incomplete.".into());
    }
    Ok(engine)
}

pub fn install_packages(command: &[String]) -> Result<String, String> {
    let Some((program, args)) = command.split_first() else {
        return Err("Empty installation command.".into());
    };
    let output = Command::new(program).args(args).output()
        .map_err(|e| format!("Could not start the package installer: {e}"))?;
    if !output.status.success() {
        return Err(output_summary(&output));
    }
    Ok(format!("Installed packages: {}", args.iter().skip(5).cloned().collect::<Vec<_>>().join(", ")))
}
