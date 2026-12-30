# TDLP

TDLP is a desktop app for Linux/Wayland that downloads Twitch VODs and clips and records live streams. It uses [twitch-dlp](https://github.com/DmitryScaletta/twitch-dlp), FFmpeg and Streamlink.

## Install

On **Linux x86_64 with a Wayland session**, paste this block into a terminal. It downloads and verifies the [v0.1.1 installer](https://github.com/offluisangel/TDLP/releases/tag/v0.1.1), then installs TDLP for your user. You need `curl`, `tar` and `sha256sum`, but not `sudo` or Rust.

```sh
(
  set -e
  tmp=$(mktemp -d)
  trap 'rm -rf -- "$tmp"' EXIT
  cd "$tmp"
  base=https://github.com/offluisangel/TDLP/releases/download/v0.1.1
  file=tdlp-v0.1.1-linux-x86_64-installer
  curl -fLsS -O "$base/$file.tar.gz"
  curl -fLsS -O "$base/$file.sha256"
  sha256sum -c "$file.sha256"
  tar -xzf "$file.tar.gz"
  sh "$file/install.sh"
)
```

Open **TDLP** from your applications menu or run `~/.local/bin/tdlp`. If you installed v0.1.0, run the same block to update the launcher icon. The installer leaves your settings and history untouched. It does not install the external tools TDLP uses to download and record.

### Requirements for downloads and recordings

Open **Settings** in TDLP to see which tools are missing:

- **Twitch lookups and downloads:** `twitch-dlp` 0.6.8 and Node.js 22+.
- **VOD assembly:** FFmpeg.
- **Live recording with Record now:** Streamlink.
- **Optional:** curl or aria2c as an alternative downloader, and Chromium for the TwitchTracker fallback.

On Arch/Omarchy, Settings can install missing system packages after you confirm (`pkexec`/`pacman`). On other distributions, install missing system packages manually. TDLP can install an isolated copy of `twitch-dlp` with npm in `$XDG_DATA_HOME/twitch-dlp-ui/dependencies`, without `sudo` or changes to mise.

## Use TDLP

In **New Download**, paste a link and click **Look Up**. Pick a quality, choose a destination, and start the download or add it to the queue. For a live channel, choose **From start** to work with its archive or **Record now** to capture the stream as it airs.

[Watch the 13-second launch video](docs/TDLP-launch.mp4)

![TDLP's New Download screen showing a Twitch link, quality and trim options, and the destination folder](docs/ss.png)

## Features

| Feature | What you can do |
| --- | --- |
| Link lookup | Look up Twitch VODs, clips and live channels, as well as TwitchTracker links. If the quality lookup fails, retry or choose **Best available**. |
| Quality and audio | Pick a video quality or audio option, choose a downloader and set a bitrate limit. |
| VOD trimming | Download the full VOD or use the timeline to select a range, a duration or everything from a start point to the end. |
| Live archive | Use **From start** to download or trim a live archive. If Twitch returns a start time but no duration, the timeline uses the time elapsed at lookup. |
| Live recording | Use [**Record now**](docs/record-now.md) with Streamlink. Set the quality and duration, and optionally have TDLP retry for a limited time while the channel is offline. |
| Output | Pick a destination folder and customize the filename. |
| Download queue | Track progress, pause or resume the active job, cancel it, remove queued jobs and clear finished, failed or cancelled entries. Pending jobs survive restarts. |
| History and recovery | Keep history across restarts, open completed videos, resume or restart interrupted jobs, and clear history. Repair a VOD with missing fragments or discard partial files. |
| Settings | Select the `twitch-dlp` engine and Node.js runtime, configure the Chromium fallback, verify the engine and check or install dependencies. |

## Platform support

TDLP runs on Linux/Wayland. The installer targets x86_64; its binary was built on Ubuntu 24.04 and tested on Omarchy. Other Linux distributions may work with Wayland, but only Arch/Omarchy has automatic system package installation. TDLP uses Unix process groups and POSIX permissions, and builds eframe with Wayland support only. Windows 11 is not supported; the port is tracked in [issue #1](https://github.com/offluisangel/TDLP/issues/1).

## Build and test from source

Install stable Rust and Cargo, then run these commands from the repository root:

```sh
cargo build --release --locked
./target/release/twitch-dlp-ui
```

Tests use Unix shell fixtures and simulated engines. Run them serially:

```sh
RUST_TEST_THREADS=1 cargo test --locked
```

[GitHub Actions CI](.github/workflows/ci.yml) runs the serial tests and a locked release build on Ubuntu 24.04 for pushes and pull requests targeting `main`. It does not publish releases or binaries.

## Storage and privacy

TDLP has no telemetry, analytics, crash reporting, accounts or automatic update checks. It sends no usage data. Network requests cover public Twitch GraphQL metadata, TwitchTracker and SullyGnome metadata, and the media and API requests made by `twitch-dlp`, Streamlink or the selected downloader. TDLP runs npm and package-manager commands only when you start them from Settings.

TDLP stores session preferences and history in `$XDG_STATE_HOME/twitch-dlp-ui/session` (or `~/.local/state/twitch-dlp-ui/session`). It strips credentials from link query strings and keeps partial downloads in `.twitch-dlp-ui/` inside the destination folder. It does not store sudo or polkit passwords.

## License

[MIT](LICENSE). TDLP is an independent frontend and is not affiliated with Twitch. It uses [twitch-dlp](https://github.com/DmitryScaletta/twitch-dlp) by Dmitry Scaletta (MIT) as an external engine.
