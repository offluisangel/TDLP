# twitch dlp ui

Desktop window for downloading Twitch VODs and clips with the external
[`twitch-dlp`](https://github.com/DmitryScaletta/twitch-dlp) engine. One field
accepts Twitch and TwitchTracker VOD links and Twitch clip links; the app lists
the qualities the engine really reports, keeps a serial in-memory queue and
shows what the engine is doing without opening a terminal.

The app never downloads, installs or upgrades the engine, never changes Node,
and never touches a file you already have: a finished download is published
under a free name (`name.mp4`, `name (2).mp4`, …).

## What it does

- Verifies the selected `twitch-dlp` executable and reports a start failure as
  an engine problem, not as unavailable media.
- Lists real formats for Twitch and TwitchTracker VODs and for Twitch clips,
  off the UI thread; edited links discard answers that arrive late.
- Offers the engine's automatic quality ("Mejor disponible") only after a
  listing failure and only as an explicit choice. Unavailable media is reported
  as unavailable and is never queued.
- VODs can be downloaded whole or as an approximate fragment range; clips are
  always complete. The window says the cut is approximate, because `twitch-dlp`
  cuts on fragments.
- One download at a time. Progress comes only from the engine's fragment
  counter for VODs; clips show an indeterminate bar, without invented speed,
  size or remaining time.
- Cancelling or failing keeps the partial files. Retry or resume them from the
  queue; discarding them is a separate, explicit action.
- Closing with active or waiting work asks first. It then stops the active
  engine, keeps its partial files, drops the pending queue and only closes the
  window once the worker has stopped. Nothing is persisted between sessions.

All user-facing copy is Spanish, following the interface convention of the
project; code, tests and documentation are English.

## Requirements

- Omarchy/Arch with Wayland. The window is `eframe`/`egui` on `glow`; the only
  Wayland backend is enabled, no X11 fallback is compiled in.
- `twitch-dlp` installed by you, reachable as `twitch-dlp` or through a path you
  choose in the app.
- `ffmpeg` on `PATH` for VOD downloads. Clips and format listing work without
  it, and the window says so instead of failing silently.
- A Node runtime that can run `twitch-dlp`, chosen by you.

## Build and run

```sh
cargo build --release
./target/release/twitch-dlp-ui
```

Checks used for this version:

```sh
cargo fmt --check
cargo test --locked --offline
cargo clippy --locked --offline --all-targets -- -D warnings
```

## Choosing the engine

The window starts a check of the engine on launch. Use **Ajustes del motor**
("engine settings") to change the executable path or to pin a Node runtime, then
press **Probar arranque** to verify again. Verification reports the version the
engine prints and whether `ffmpeg` is usable.

If the executable exists but does not start, the window shows that diagnosis and
offers the settings again; it does not claim the media is unavailable and it
does not install anything.

### Local `mise` wrinkle

If `twitch-dlp` is installed through a Node version managed by `mise`, the
`twitch-dlp` on `PATH` may not start outside a `mise` shell. Two supported ways
to start the app:

1. Keep an external wrapper script (for example `~/bin/twitch-dlp-mise` that
   runs `mise exec node@<version> -- twitch-dlp "$@"`) and point the app at that
   script. Nothing else is needed.
2. Leave the executable as `twitch-dlp` and write the Node version in
   **Versión de Node con mise**, for example `26.13.0`. The app then launches
   `mise exec node@26.13.0 -- twitch-dlp …` for checks, listings and downloads.
   The runtime is still the one you installed; the app does not install Node or
   switch the global version.

### Engine override for local checks

To verify the integrated window without touching your installation, the engine
path can be given explicitly:

```sh
twitch-dlp-ui --engine /path/to/fake-twitch-dlp
TWITCH_DLP_UI_ENGINE=/path/to/fake-twitch-dlp twitch-dlp-ui
```

The command line wins over the environment variable, which wins over
`twitch-dlp` from `PATH`. Use it with a fake engine while checking the UI: the
app then exercises verification, listing, queueing and shutdown without any
media download.

## Where downloads go

Choose the destination folder in the window; it defaults to `~/Downloads`.
Downloads are staged in `.twitch-dlp-ui/` inside that folder so a retry can
continue from the fragments the engine already wrote. Cancelling or failing
keeps that staging folder; discarding partial files removes only the app's own
staging copy. A published file is never overwritten.

## Scope

Not in this version: live streams, parallel downloads, a persistent queue or
history, background downloads after closing, real pause, frame-exact cuts,
installing or updating the engine, and support outside Omarchy/Arch with
Wayland.

`docs/specs/vod-desk-v1.md` is the functional authority; the artboards under
`design/vod-desk/` are visual references only, so their mock names, thumbnails
and metrics are illustrative and are not used by the app.
