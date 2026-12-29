# Download controls

Right-click **Twitch link** and choose **Paste**, or use Ctrl+V. Enter a VOD, clip, TwitchTracker link or live channel URL and select **Look Up**. When available, the details panel shows the title, streamer, date and duration from a separate public Twitch query through Node. Missing metadata does not block the format list or manual trimming.

- **Minutes:** leave Start empty for the beginning, or enter minutes or a clock time. For example, Start `10` and Duration `5` request 00:10:00–00:15:00. Choose 5, 15 or 30 minutes or type a custom duration.
- **Trim:** drag the two handles when Twitch reports a duration, or enter an explicit start and end. When the VOD duration is known, Trim rejects an end beyond it. **To end:** enter only the start. Cuts use nearby fragment boundaries. On a live VOD use a finite end only within the available footage; it is not a timer for future footage. Clips download in full.
- **Rate limit:** enter a positive integer in KiB/s or leave blank. The engine controls actual throughput.
- **Pause** suspends the active Linux process group. **Resume** continues it while the app stays open. Remote connections can expire during a long pause. Size, speed and ETA appear only when available.

## Live channels

- **From start** uses `twitch-dlp --live-from-start`. The channel needs an accessible broadcast archive. Use Minutes to take a range of the available footage.
- **Record now** records the best available live stream to a `.ts` file using Streamlink. Enter 1–5999 minutes. Recording starts when the job reaches the front of the queue. Streamlink rounds the duration to a segment boundary, and the broadcast may end sooner. This mode does not use VOD format, rate or fragment options.

## Advanced options

For VODs and clips, open **Advanced options** to review the current downloader. The default is Fetch. To use curl or aria2c, install the corresponding executable separately. The VOD audio policy controls whether `twitch-dlp` checks for alternative audio on muted fragments: automatic, best quality, any quality, same format or off. There is no guarantee that alternate audio exists. Keeping fragments uses extra disk space: look for the `.fragments` folder beside the finished file.

## After closing

In **Queue → Previous session**, check the recording duration or VOD range and transfer options before selecting **Restart**. This starts a fresh download with the saved options. It does not resume a stopped process or reuse partial files. A live channel resolves to its current broadcast. **Queue → History** lists completed videos; **Open video** uses the system viewer via `gio`.

The app remembers the destination and last requested quality when available. Use **Settings → Load saved engine settings** to review saved executable and Node values before **Verify engine**. Saved paths are not run automatically.

Session data lives in `$XDG_STATE_HOME/twitch-dlp-ui/session` or `~/.local/state/twitch-dlp-ui/session`. To remove completed entries, select **Clear** beside **History** and confirm. This leaves video files, current queue entries and pending downloads intact. Clearing terminal queue rows does not delete videos or the separate history.

## Resume and filenames

Closing the window or an unexpected exit keeps a completed VOD's verified fragments in `.twitch-dlp-ui`. A saved pending VOD that still has its original fragments shows **Resume** in **Queue → Previous session**. Resume reuses that job's staging only when the link, format, range and audio policy match. A different format or a clip/live channel starts fresh; old files are not deleted by this decision. Use **Restart** to start a fresh attempt intentionally. Explicit Cancel -> Retry works within the running app.

**Filename** accepts literal text and `{title}`, `{uploader}`, `{id}` and `{date}`. Double braces (`{{` / `}}`) produce literal braces. The preview shows the resolved `.mp4` name (a range suffix and actual extension are composed when publishing). Missing metadata disables Download with the reason; the default `{id}` always works. Invalid path characters become hyphens, names are length-bounded, and an existing file is never overwritten (` (2)` suffix). Templates and the resolved name are saved with the session.

## Waiting for a live channel

For a channel, enter **Wait if offline (min)** from 1 to 1440 (blank or 0 disables waiting). You can queue the channel even when Look Up reports it is offline. A failed attempt is retried every 10 seconds. While retrying it shows **Waiting for channel**; other ready jobs can run during the delay. Cancelling ends the wait. Permanent engine/FFmpeg failures are not retried. After the chosen window the job fails visibly and keeps partials. The wait budget begins when the first attempt finishes.

This waits by retrying the normal channel command in the app, not by handing `--retry-streams` to twitch-dlp. Streamlink's segment duration still applies to **Record now**.

## Linux Wayland workspace-switch responsiveness

On Linux Wayland this app requests a non-waiting EGL swap interval (eframe `vsync: false`). Some Mesa drivers can block Wayland events behind surface presentation after a frame commit, making Hyprland offer Force Quit/Wait while the worker keeps downloading. Other platforms and X11 keep the normal waiting default. Launch with `TWITCH_DLP_UI_VSYNC=1 ./target/debug/twitch-dlp-ui` to restore waiting for comparison; `TWITCH_DLP_UI_VSYNC=0` requests non-waiting explicitly. This affects presentation only, not downloads or the desktop configuration. If the warning still appears, record when it happened (leaving/returning to the workspace), launch flags, and whether downloads continued, then correlate a Wayland trace rather than assuming the window was responsive.

## Quality list and tracker retries

Quality lookup shows every playable format reported by `twitch-dlp -F`. Its real table marks the original stream with `source: true` and transcodes with `source: null`; both are playable. The list puts the original/source first, then higher-bitrate video qualities, with audio-only last. The default remains the highest source quality.

For TwitchTracker links, `twitch-dlp` may use its experimental isolated Chromium fallback to read the stream date. If listing fails with a browser/CDP startup error, the app retries that lookup once automatically. A second failure is shown normally; verify the configured Chromium executable or try Look Up again. This retry does not apply to ordinary wrong-link or unavailable-media errors and never starts a download by itself.

TwitchTracker metadata comes from SullyGnome's public stream row. Its duration field is `length` in minutes, not `durationSeconds`; the app converts it to seconds so the Trim timeline is available with the same approximate boundaries as other VODs. Stream length from the stats service can be rounded to minutes; the Trim rail and final cut are approximate.

## Repairing a failed merge

When a VOD download fails or is cancelled after fragments were saved, the job card offers **Repair download** next to **Resume** and **Discard partial files**. Repair runs `twitch-dlp --merge-fragments` on the app-owned staging file and reassembles existing fragments without fetching the media again. It preserves the original range and audio policy. On success the file is published with the same collision-safe naming, then private staging is removed. If fragments or their playlist are missing or the merge still fails, the job remains failed and shows the engine error. **Resume** still downloads missing fragments and merges; **Repair download** only reassembles what is already present.

## Chromium fallback settings

**Settings → Chromium fallback** controls the browser used only by `twitch-dlp` for sites such as TwitchTracker:

- **Run Chromium headless** enables `--webbrowser-headless yes`.
- **Chromium executable** is an optional path/name (`--webbrowser-executable`); blank uses automatic detection.
- **Launch timeout** accepts 1–120 seconds (`--webbrowser-timeout`).
- **DevTools port** accepts 1024–65535 (`--webbrowser-cdp-port`); default 9222.

Defaults pass no browser options, keeping upstream behavior. Changes apply after **Verify engine**; invalid values disable verification and show why. Browser flags reach format lookup and downloads but are not passed to the metadata helper. The fallback remains isolated by twitch-dlp, not your daily Chromium profile. If DevTools startup fails once, the lookup already retries once automatically.

## Installing and checking dependencies

Open **Settings**: the Dependencies section reports the tools found on `PATH`.

- **Install twitch-dlp locally** runs npm with `--ignore-scripts --save-exact` into `$XDG_DATA_HOME/twitch-dlp-ui/dependencies/twitch-dlp` (or `~/.local/share/...`), pinned to twitch-dlp 0.6.8. It needs Node >=22 and npm, uses no sudo, and does not modify mise or global npm packages. When finished, the app automatically selects that executable, clears any pinned mise Node setting, and verifies it. To remove it, close the app and delete the isolated dependency folder.
- **Install required packages** is enabled on Arch/Omarchy when FFmpeg, Streamlink, npm or other required packages are missing. Clicking shows the exact packages and starts `pkexec pacman -S --needed --noconfirm <packages>`; polkit prompts for system authorization. No packages are installed at startup or while you are not looking.
- **Install optional packages** installs only missing optional tools: curl (optional downloader), aria2c (Aria2c downloader) and Chromium (TwitchTracker fallback).
- Other Linux distributions: automatic package installation is currently limited to Arch/Omarchy. The app shows which packages are missing so you can install them with your package manager; the local twitch-dlp installer remains unprivileged when npm exists.
- The app never stores sudo/polkit passwords or proxy credentials. npm and pacman output is summarized in the Settings dialog. The installer runs off the UI thread; closing the dialog does not cancel an in-progress installation.

### Platform scope

This Linux build is intended and tested for Omarchy/Arch. Other Linux distributions can run it at their own risk (Wayland session required) and use dependency diagnosis/manual packages. Windows is not supported yet: current code relies on Unix process groups, permissions, and Wayland-only eframe integration. Windows needs a separate port branch and cannot be validated from this Linux build.

### Manual verification on Omarchy

1. **Repair:** start a real VOD download, let a few fragments finish, cancel it, then from the failed card choose **Repair download**. With complete fragments it should publish without network; with missing fragments it should fail and **Resume** should fetch the rest.
2. **Chromium:** in Settings change the DevTools port to a free value, enable headless, click **Verify engine**, then look up a TwitchTracker link. Check the TwitchTracker fallback launches with those options. Invalid ports/timeouts should disable Verify with a message. Restart the app and verify values persist; click Verify before using them.
3. **Local twitch-dlp:** delete `~/.local/share/twitch-dlp-ui/dependencies/twitch-dlp` if present, open Settings → **Install twitch-dlp locally**. Confirm npm installs in the app data folder, the Executable path switches automatically, and engine verification shows 0.6.8. Confirm `mise` current Node and global npm package list are unchanged.
4. **System packages:** with a missing package available (for example aria2c), click optional packages and confirm the polkit prompt lists the expected package. Cancelling polkit must leave the system unchanged and show an error/status, not crash. Use a container/VM or package rollback if you want to test on another Arch machine first.
