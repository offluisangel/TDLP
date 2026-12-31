#![cfg(windows)]
#![allow(dead_code)]

#[path = "../src/app/dependencies.rs"]
mod dependencies;
#[path = "../src/app/settings.rs"]
mod settings;

use std::{ffi::OsStr, fs, path::PathBuf};

fn native_node() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .filter(|path| path.is_absolute())
        .map(|path| path.join("node.exe"))
        .find(|path| path.is_file())
        .expect("the Windows test environment needs Node.js on PATH")
}

fn scratch(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("twitch-dlp-ui-{name}-{}", std::process::id()));
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn windows_dependency_discovery_checks_exe_and_standard_chrome_locations() {
    let root = scratch("win-discovery");
    let path = root.join("bin");
    fs::create_dir_all(&path).unwrap();
    for name in ["ffmpeg.exe", "ffprobe.exe", "streamlink.exe", "node.exe"] {
        fs::write(path.join(name), b"test").unwrap();
    }
    let chrome = root.join("Google/Chrome/Application");
    fs::create_dir_all(&chrome).unwrap();
    fs::write(chrome.join("chrome.exe"), b"test").unwrap();
    let report = dependencies::report_windows_from(
        Some(OsStr::new(path.to_str().unwrap())),
        Some(&root),
        Some(&root.join("Google/Chrome/Application/chrome.exe")),
    );
    assert!(report.ffmpeg);
    assert!(report.streamlink);
    assert!(report.chromium);
    assert!(report.npm.is_none());
}

#[test]
fn windows_local_install_resolves_package_script_not_cmd_shim() {
    let root = scratch("win-local");
    let script = root.join("twitch-dlp/node_modules/twitch-dlp/twitch-dlp.js");
    fs::create_dir_all(script.parent().unwrap()).unwrap();
    fs::write(&script, "").unwrap();
    assert_eq!(dependencies::local_engine_path(&root), script);
}

#[test]
fn windows_javascript_engine_launch_uses_node_and_script_as_argv() {
    let root = scratch("win-launch");
    let script = root.join("twitch-dlp.js");
    fs::write(&script, "").unwrap();
    let settings = settings::EngineSettings::new(script.to_string_lossy());
    let (program, args) = settings.launch().unwrap();
    assert_eq!(PathBuf::from(program), native_node());
    assert_eq!(args, [script.to_string_lossy().to_string()]);
}

#[test]
fn windows_cmd_shim_is_only_mapped_when_sibling_package_layout_is_verified() {
    let root = scratch("win-shim");
    let shim_dir = root.join("npm");
    fs::create_dir_all(&shim_dir).unwrap();
    fs::write(shim_dir.join("twitch-dlp.cmd"), "untrusted shim text").unwrap();
    let script = shim_dir.join("node_modules/twitch-dlp/twitch-dlp.js");
    fs::create_dir_all(script.parent().unwrap()).unwrap();
    fs::write(&script, "").unwrap();
    let (program, args) = settings::EngineSettings::new(shim_dir.join("twitch-dlp.cmd").to_string_lossy()).launch().unwrap();
    assert_eq!(PathBuf::from(program), native_node());
    assert_eq!(args, [script.to_string_lossy().to_string()]);
    assert!(settings::EngineSettings::new(root.join("untrusted.cmd").to_string_lossy()).launch().is_none());
    assert!(settings::EngineSettings::new(root.join("untrusted.bat").to_string_lossy()).launch().is_none());
}

#[test]
fn windows_default_destination_uses_the_user_profile() {
    if let Some(profile) = std::env::var_os("TDLP_TEST_EXPECTED_PROFILE") {
        assert_eq!(PathBuf::from(settings::EngineSettings::default_destination()), PathBuf::from(profile).join("Downloads"));
        return;
    }
    let profile = std::env::temp_dir().join("tdlp-windows-profile");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "windows_default_destination_uses_the_user_profile"])
        .env("TDLP_TEST_EXPECTED_PROFILE", &profile)
        .env("USERPROFILE", &profile)
        .env("HOME", profile.join("unrelated-home"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert!(output.stderr.is_empty());
}

#[test]
fn isolated_install_uses_fixed_pinned_npm_arguments_without_lifecycle_scripts() {
    let args = dependencies::local_install_command(std::path::Path::new("C:/user/app-data"));
    let strings: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    assert!(strings.iter().any(|arg| arg == "--ignore-scripts"));
    assert!(strings.iter().any(|arg| arg == "twitch-dlp@0.6.8"));
}

#[test]
fn windows_report_finds_npm_cli_and_ffprobe_without_running_command_shims() {
    let root = scratch("win-npm");
    let node_dir = root.join("node");
    let npm_cli = node_dir.join("node_modules/npm/bin/npm-cli.js");
    fs::create_dir_all(npm_cli.parent().unwrap()).unwrap();
    fs::write(node_dir.join("node.exe"), b"test").unwrap();
    fs::write(node_dir.join("npm.cmd"), "untrusted shim text").unwrap();
    fs::write(&npm_cli, "").unwrap();
    fs::write(node_dir.join("ffprobe.exe"), b"test").unwrap();
    let report = dependencies::report_windows_from(Some(OsStr::new(node_dir.to_str().unwrap())), Some(&root), None);
    assert_eq!(report.npm.as_deref(), Some(npm_cli.as_path()));
    assert!(report.ffprobe);
}

#[test]
fn windows_disables_npm_install_when_native_node_is_missing() {
    let root = scratch("win-npm-without-node");
    let cli = root.join("node_modules/npm/bin/npm-cli.js");
    fs::create_dir_all(cli.parent().unwrap()).unwrap();
    fs::write(&cli, "").unwrap();
    let report = dependencies::report_windows_from(Some(root.as_os_str()), None, None);
    assert!(report.npm.is_none());
}
