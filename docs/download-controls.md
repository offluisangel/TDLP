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
