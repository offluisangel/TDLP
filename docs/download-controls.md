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
