# Set up TDLP's download tools on Windows

TDLP and its installer do not install system tools. Install [Node.js 22 or newer](https://nodejs.org/), [FFmpeg and FFprobe](https://ffmpeg.org/download.html#build-windows), and [Streamlink](https://streamlink.github.io/install.html#windows) as needed. Add their executable folders to your user `PATH`, then restart TDLP.

In **Settings**, choose **Install twitch-dlp locally** to install the pinned package under `%LOCALAPPDATA%\twitch-dlp-ui\dependencies`, then verify the engine. This action requires Node.js with npm and downloads `twitch-dlp` only when requested. For an already installed copy, select `twitch-dlp.js` or a native executable. TDLP resolves the standard npm-generated `twitch-dlp.cmd` layout to its JavaScript entrypoint rather than passing media URLs through the command shell. `yt-dlp` is a different utility and does not replace this engine.

Chromium or Chrome is optional for the TwitchTracker fallback. Set its `.exe` path in **Settings** if you want to choose the browser explicitly, then verify the engine again. Leave the Node version field blank to use the Node.js already on your `PATH`.
