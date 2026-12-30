# TDLP

Linux/Wayland desktop UI for downloading Twitch VODs, clips and live channels using [`twitch-dlp`](https://github.com/DmitryScaletta/twitch-dlp), FFmpeg and Streamlink.

[**Watch the 13-second launch video**](docs/TDLP-launch.mp4)

![TDLP’s New Download screen showing a Twitch link, quality and trim options, and the destination folder](docs/ss.png)

## Features

Browse Twitch, TwitchTracker and live-channel links; choose VOD quality, trim ranges with a timeline, cap bitrate and customize filenames. The queue supports progress, pause/resume, cancellation, history, interruption recovery and explicit VOD fragment repair. Live options include archive start, Streamlink capture with a duration, and bounded automatic retries while a channel is offline. In **From start** mode, if Twitch reports a start time but no duration, the trim timeline uses the elapsed time at lookup.

Settings include engine/Node selection, Chromium fallback controls, dependency status and installation. Pending jobs and finished history survive restarts; settings and history are stored locally.

## Requirements

- Rust stable and Cargo
- Linux with a Wayland session
- `twitch-dlp` 0.6.8 and Node.js 22+ for Twitch requests
- FFmpeg for VOD assembly
- Streamlink for **Record now**
- Optional: curl or aria2c as downloaders, Chromium for the TwitchTracker fallback

On Arch/Omarchy, missing required packages can be installed from **Settings** after confirmation via `pkexec`/`pacman`. The app can install an isolated `twitch-dlp` with npm under `$XDG_DATA_HOME/twitch-dlp-ui/dependencies` without sudo or mise changes. Other Linux distributions are guided manually.

## Build and test

```sh
cargo build --release --locked
./target/release/twitch-dlp-ui
```

Tests use Unix shell fixtures and simulated engines; run them serially:

```sh
RUST_TEST_THREADS=1 cargo test --locked
```

[GitHub Actions CI](.github/workflows/ci.yml) runs the serial test suite and a locked release build on Ubuntu 24.04 for pushes and pull requests targeting `main`. It does not publish releases or binaries.

## Storage and privacy

TDLP has no telemetry, analytics, crash reporting, accounts, or automatic update checks. It sends no usage data. Network requests are public Twitch GraphQL metadata, TwitchTracker/SullyGnome metadata, and media/API requests made by `twitch-dlp`, Streamlink or the selected downloader. npm and package-manager commands run only after you start them from Settings.

Session preferences and history live in `$XDG_STATE_HOME/twitch-dlp-ui/session` (or `~/.local/state/twitch-dlp-ui/session`); links are normalized to drop query credentials. Partial downloads stay inside the chosen destination under `.twitch-dlp-ui/`. The app stores no sudo/polkit passwords.

## Platform scope

Linux/Wayland only. The current implementation depends on Unix process groups and POSIX permissions, and builds eframe with Wayland support only. Windows 11 is not supported and no Windows code is implemented yet; the port is tracked in issue [#1](https://github.com/offluisangel/TDLP/issues/1). Other Linux distributions may work on Wayland but automatic system package installation is limited to Arch/Omarchy.

## License

MIT. See [LICENSE](LICENSE).

TDLP is an independent frontend, not affiliated with Twitch. It uses [`twitch-dlp`](https://github.com/DmitryScaletta/twitch-dlp) by Dmitry Scaletta (MIT) as an external engine, plus optional Streamlink, FFmpeg, curl, aria2c and Chromium.
