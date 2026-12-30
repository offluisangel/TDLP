# Choose a quality for Record now

1. Paste a Twitch channel link and select **Look Up**, then **Record now**.
2. Set **Duration (min)** and use **Quality** beside it. **Best** is the
   default and can be queued even if Streamlink can't list any qualities.
3. To request a specific quality, select one of the names Streamlink found
   for this channel, then choose **Download** to add the recording to the queue.

Recording starts when the job reaches the front of the queue. If a specific
quality is no longer available, the job fails with a message instead of
switching to another quality. Look up the channel again to choose a different
quality, or select **Best** to let Streamlink choose. **From start** still uses
twitch-dlp and its own quality list.
