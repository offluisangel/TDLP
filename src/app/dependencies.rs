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
    pub ffprobe: bool,
    pub streamlink: bool,
    pub curl: bool,
    pub aria2c: bool,
    pub chromium: bool,
    pub npm: Option<PathBuf>,
    pub local_twitch_dlp: Option<PathBuf>,
    pub arch_like: bool,
}

impl DependencyReport {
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
    #[cfg(windows)]
    {
        return env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(|root| root.join("twitch-dlp-ui/dependencies"));
    }
    #[cfg(not(windows))]
    {
        let absolute = |key| {
            env::var_os(key)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        absolute("XDG_DATA_HOME")
            .or_else(|| absolute("HOME").map(|home| home.join(".local/share")))
            .map(|root| root.join("twitch-dlp-ui/dependencies"))
    }
}

pub fn local_engine_path(root: &Path) -> PathBuf {
    #[cfg(windows)]
    { root.join("twitch-dlp/node_modules/twitch-dlp/twitch-dlp.js") }
    #[cfg(not(windows))]
    { root.join("twitch-dlp/node_modules/.bin/twitch-dlp") }
}

fn executable_names(name: &str) -> &'static [&'static str] {
    match name {
        "chromium" => {
            #[cfg(windows)]
            { &["chromium", "chromium-browser", "google-chrome", "google-chrome-stable", "chrome.exe"] }
            #[cfg(not(windows))]
            { &["chromium", "chromium-browser", "google-chrome", "google-chrome-stable"] }
        }
        _ => &[],
    }
}

fn find_named(names: &[&str], path_env: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path_env = path_env?;
    for name in names {
        for directory in env::split_paths(path_env) {
            if !directory.is_absolute() { continue; }
            #[cfg(windows)]
            let candidates = {
                let name_path = Path::new(name);
                if name_path.extension().is_some() { vec![directory.join(name)] }
                else { vec![directory.join(format!("{name}.exe")), directory.join(name)] }
            };
            #[cfg(not(windows))]
            let candidates = vec![directory.join(name)];
            for candidate in candidates {
                let Ok(metadata) = fs::metadata(&candidate) else { continue };
                #[cfg(windows)]
                let executable = metadata.is_file();
                #[cfg(not(windows))]
                let executable = {
                    use std::os::unix::fs::PermissionsExt;
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                };
                if executable { return Some(candidate); }
            }
        }
    }
    None
}

pub fn report() -> DependencyReport {
    #[cfg(windows)]
    {
        let path = env::var_os("PATH");
        let root = app_data_root();
        let chrome = ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(env::var_os)
            .map(PathBuf::from)
            .map(|base| base.join("Google/Chrome/Application/chrome.exe"))
            .find(|candidate| candidate.is_file());
        return report_windows_from(path.as_deref(), root.as_deref(), chrome.as_deref());
    }
    #[cfg(not(windows))]
    {
        report_from(
            env::var_os("PATH").as_deref(),
            app_data_root().as_deref(),
            Path::new("/etc/os-release"),
        )
    }
}

#[cfg(windows)]
pub fn report_windows_from(path_env: Option<&std::ffi::OsStr>, root: Option<&Path>, chrome: Option<&Path>) -> DependencyReport {
    let has = |name: &str| find_named(&[name], path_env).is_some();
    let npm = windows_node(path_env).and_then(|_| find_npm_cli(path_env));
    let local = root.map(local_engine_path).filter(|path| path.is_file());
    DependencyReport {
        ffmpeg: has("ffmpeg"),
        ffprobe: has("ffprobe"),
        streamlink: has("streamlink"),
        curl: has("curl"),
        aria2c: has("aria2c"),
        chromium: find_named(executable_names("chromium"), path_env).is_some()
            || chrome.is_some_and(Path::is_file),
        npm,
        local_twitch_dlp: local,
        arch_like: false,
    }
}

#[cfg(windows)]
pub(crate) fn windows_node(path_env: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    find_named(&["node.exe"], path_env)
}

#[cfg(windows)]
fn find_npm_cli(path_env: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path_env = path_env?;
    for directory in env::split_paths(path_env).filter(|path| path.is_absolute()) {
        let cli = directory.join("node_modules/npm/bin/npm-cli.js");
        if cli.is_file() { return Some(cli); }
    }
    env::var_os("APPDATA").map(PathBuf::from)
        .map(|root| root.join("npm/node_modules/npm/bin/npm-cli.js"))
        .filter(|path| path.is_file())
}

#[cfg(not(windows))]
pub fn report_from(path_env: Option<&std::ffi::OsStr>, root: Option<&Path>, os_release: &Path) -> DependencyReport {
    let has = |name: &str| find_named(&[name], path_env).is_some();
    let local = root.map(local_engine_path).filter(|path| path.is_file());
    let release = fs::read_to_string(os_release).unwrap_or_default();
    DependencyReport {
        ffmpeg: has("ffmpeg"),
        ffprobe: has("ffprobe"),
        streamlink: has("streamlink"),
        curl: has("curl"),
        aria2c: has("aria2c"),
        chromium: find_named(executable_names("chromium"), path_env).is_some(),
        npm: find_named(&["npm"], path_env),
        local_twitch_dlp: local,
        arch_like: is_arch_like(&release),
    }
}

#[cfg(not(windows))]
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
    #[cfg(windows)]
    let output = {
        let node = windows_node(env::var_os("PATH").as_deref())
            .ok_or_else(|| "Node.js is required; install Node.js 22 or newer and restart the app.".to_owned())?;
        Command::new(node).arg(npm).args(&args).output()
    }.map_err(|e| format!("Could not start Node.js/npm: {e}"))?;
    #[cfg(not(windows))]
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
