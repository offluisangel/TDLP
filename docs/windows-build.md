# Build and package TDLP for Windows

Use Windows 11 x64 with stable Rust and Visual Studio Build Tools (Desktop development with C++). The Windows package is built locally; these steps do not publish a release.

## Build the app

From the repository root in PowerShell:

```powershell
rustup target add x86_64-pc-windows-msvc
cargo +stable test --locked --target x86_64-pc-windows-msvc
cargo +stable build --release --locked --target x86_64-pc-windows-msvc
.\target\x86_64-pc-windows-msvc\release\twitch-dlp-ui.exe
```

## Package the app

Use [NSIS 3.13](https://nsis.sourceforge.io/Download). Point the build script at its compiler if it is not already on `PATH`:

```powershell
.\installer\windows\build.ps1 -MakeNSISPath 'C:\Tools\NSIS\Bin\makensis.exe'
```

The script uses the Cargo package version and writes `target\tdlp-<version>-windows-x64-setup.exe`. Use `-Version` to specify the release version or `-InputPath` and `-OutputPath` to override the paths. It packages the existing binary; it does not build, sign, install or publish it.

The installer is per-user. It adds a Start menu shortcut and an uninstall entry without requesting elevation. It bundles only TDLP and its license, not Node.js, FFmpeg, Streamlink or Chromium. Uninstall does not delete settings, history, installed tools or downloads. Locally built installers are unsigned; verify the source and checksum before distributing or running a downloaded build.

## Checks before release

- On a disposable Windows user, run `installer/windows/test-install.ps1 -InstallerPath <setup.exe>` to check registration, the installed executable and uninstall. It writes temporary files, a user uninstall entry and a Start menu shortcut, so it refuses to run for a user with a registered copy of TDLP.
- In a clean Windows 11 desktop, also start TDLP from the Start menu. After uninstall, check that the app and shortcut are gone but settings and downloads are intact.
- With your own or authorized media, exercise download, pause/resume, cancel, history and restart, live capture, repair, and the Chromium fallback. Check that dependency installation still requires an explicit action.
- Run the existing Linux suite and try the same branch on Omarchy before merging. The Windows [CI workflow](../.github/workflows/ci.yml) uses Windows Server and cannot replace the Windows 11 desktop check.
