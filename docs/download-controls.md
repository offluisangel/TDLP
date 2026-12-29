# Download controls

Paste a VOD, clip, TwitchTracker link or live channel URL and select **Look Up**. A channel URL requests the ongoing VOD from the beginning (`--live-from-start`), not a recording starting now. The channel needs an accessible broadcast archive.

- **Minutes:** leave Start empty for the beginning, or enter minutes or a clock time. For example, Start `10` and Duration `5` request 00:10:00–00:15:00. Choose 5, 15 or 30 minutes or type a custom duration.
- **Trim:** enter an explicit start and end. **To end:** enter only the start. Cuts use nearby fragment boundaries. On a live VOD use a finite end only within the available footage; it is not a timer for future footage. Clips download in full.
- **Rate limit:** enter a positive integer in KiB/s or leave blank. The engine controls actual throughput.
- **Pause** suspends the active Linux process group. **Resume** continues it while the app stays open. Remote connections can expire during a long pause. Size, speed and ETA appear only when available.

## After closing

In **Queue → Previous session**, **Restart** starts a fresh download with the saved options. It does not resume a stopped process or reuse partial files. A live channel resolves to its current broadcast. **Queue → History** lists completed videos; **Open video** uses the system viewer via `gio`.

The app remembers the destination and last requested quality when available. Use **Settings → Load saved engine settings** to review saved executable and Node values before **Verify engine**. Saved paths are not run automatically.

Session data lives in `$XDG_STATE_HOME/twitch-dlp-ui/session` or `~/.local/state/twitch-dlp-ui/session`. Clearing terminal queue rows does not delete videos or the separate history.
