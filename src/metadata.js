// Public persisted queries used by twitch-dlp 0.6.8. No playback or preview requests.
const [, kind, id] = process.argv;
const queries = {
    video: ['VideoMetadata', 'b3da056388e7d942c097815e6547094119d4c78400af72ca4ee045ba8b422690',
        { channelLogin: '', videoID: id }],
    clip: ['ShareClipRenderStatus', 'caf6ca9230dbca3314a0bca6f290c44bb26dfd6014c132c8f4c359750f4a87a5',
        { slug: id }],
    user: ['StreamMetadata', '8f3c9ee3a77ff7e648268ac5daad6b36f2add690c628ec819e2e26aebc5cb767',
        { channelLogin: id }],
};

const signal = AbortSignal.timeout(4000);

async function request(url, options) {
    const response = await fetch(url, { ...options, redirect: 'error', signal });
    if (!response.ok) return;
    const chunks = [];
    let size = 0;
    for await (const chunk of response.body) {
        size += chunk.length;
        if (size > 256 * 1024) return;
        chunks.push(chunk);
    }
    return JSON.parse(Buffer.concat(chunks).toString());
}

// Match twitch-dlp's public stats-service lookup, not its browser fallback.
// Stream IDs identify rows, not Twitch videos. Bound the number of pages too.
async function trackerStream() {
    const [login, streamId] = id.split('/');
    const base = 'https://sullygnome.com/api';
    const results = await request(`${base}/standardsearch/${encodeURIComponent(login)}`);
    const channel = results?.find(row => row.itemtype === 1 && row.siteurl === login);
    if (!channel || !/^\d+$/.test(String(channel.value))) return;
    const table = `${base}/tables/channeltables/streams/365/${channel.value}/%20`;
    for (let page = 0; page < 3; page++) {
        const rows = await request(`${table}/${page + 1}/1/desc/${page * 100}/100`);
        const stream = rows?.data?.find(row => String(row.streamId) === streamId);
        if (stream) {
            return { login, createdAt: stream.startDateTime, title: stream.streamTitle,
                durationSeconds: Number.isFinite(stream.durationSeconds)
                    ? stream.durationSeconds
                    : Number.isFinite(stream.length) ? stream.length * 60 : undefined };
        }
        if (!(rows?.recordsFiltered > (page + 1) * 100)) break;
    }
}

async function twitchItem() {
    const [operationName, sha256Hash, variables] = queries[kind];
    const [result] = await request('https://gql.twitch.tv/gql', {
        method: 'POST',
        headers: { 'Client-Id': 'kimne78kx3ncx6brgo4mv6wki5h1ko' },
        body: JSON.stringify([{ operationName, variables,
            extensions: { persistedQuery: { version: 1, sha256Hash } } }]),
    });
    return result?.data?.[kind];
}

async function lookup() {
    const item = kind === 'tracker' ? await trackerStream() : await twitchItem();
    const live = kind === 'user';
    if (!item || (live && !item.stream)) return;
    const owner = item.owner ?? item.broadcaster ?? item;
    const created = (live ? item.stream : item).createdAt;
    let duration = item.lengthSeconds ?? item.durationSeconds;
    // StreamMetadata may report the start but no length for an ongoing broadcast.
    if (live && !(Number.isFinite(duration) && duration >= 1) && /^\d{4}-\d{2}-\d{2}T/.test(created)) {
        duration = Math.floor((Date.now() - Date.parse(created)) / 1000);
    }
    const clean = value => typeof value === 'string' ? value.replace(/[\x00-\x1f]+/g, ' ').trim() : '';
    const fields = [
        clean(live ? item.lastBroadcast?.title : item.title),
        clean(owner.displayName) || clean(owner.login) || (live ? id : ''),
        /^\d{4}-\d{2}-\d{2}T/.test(created) && Number.isFinite(Date.parse(created)) ? created.slice(0, 10) : '',
        Number.isFinite(duration) && duration > 0 ? Math.floor(duration) : '',
    ];
    process.stdout.write(fields.join('\0'));
}

lookup().catch(() => { process.exitCode = 1; });
