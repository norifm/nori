// How the web client holds up with a large library: a made-up server with N songs (10,000 by default), an
// album for every 12 of them, an artist for every 48 and one playlist with them all. For each long page and
// the queue it prints how long it took to be drawn, how many elements it holds, the longest the page stood
// still meanwhile and while it was scrolled through, and the memory the page's scripts hold.
//
//   npm --prefix web/check install && node web/check/scale.mjs [N] [page,...]
//
// It serves web/dist through web/serve.py on a port of its own. Not one of CI's checks: it only measures.
import { spawn } from "node:child_process";
import http from "node:http";
import { fileURLToPath } from "node:url";
import puppeteer from "puppeteer-core";
import { chrome } from "./chrome.mjs";
import { signIn } from "./signin.mjs";

const N = Number(process.argv[2] ?? 10000);
const only = process.argv[3]?.split(",");
const [PER_ALBUM, PER_ARTIST] = [12, 48];
const [albums, artists] = [Math.ceil(N / PER_ALBUM), Math.ceil(N / PER_ARTIST)];
/** The made-up library's words. */
const words = ["Quiet", "Silver", "Northern", "Paper", "Slow", "Winter", "Golden", "Hollow", "Second", "Bright", "River", "Glass", "Morning", "Violet", "Distant", "Open", "Little"];
const name = (i, k) => `${words[(i * 7 + k) % words.length]} ${words[(i * 11 + k * 3) % words.length]} ${i}`;
const artist = (i) => ({ id: `ar${i}`, name: name(i, 1), coverArt: `ar${i}`, albumCount: PER_ARTIST / PER_ALBUM });
const album = (i) => {
  const by = Math.floor((i * PER_ALBUM) / PER_ARTIST);
  return { id: `al${i}`, name: name(i, 2), artist: name(by, 1), artistId: `ar${by}`, coverArt: `al${i}`, songCount: PER_ALBUM, duration: PER_ALBUM * 60, year: 1970 + (i % 55), genre: words[i % 9], created: new Date(1.6e12 + i * 1e6).toISOString() };
};
const song = (i) => {
  const a = album(Math.floor(i / PER_ALBUM));
  return { id: `so${i}`, parent: a.id, isDir: false, title: name(i, 3), album: a.name, albumId: a.id, artist: a.artist, artistId: a.artistId, coverArt: a.id, track: (i % PER_ALBUM) + 1, year: a.year, genre: a.genre, duration: 60, size: 960044, suffix: "wav", contentType: "audio/wav", bitRate: 128, type: "music", created: a.created, playCount: i % 13, ...(i % 40 ? {} : { starred: a.created }) };
};
const some = (n, make, from = 0, size = n) => Array.from({ length: Math.max(0, Math.min(size, n - from)) }, (_, i) => make(from + i));
const PNG = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkqPpfDwAEgAH/3o6qNwAAAABJRU5ErkJggg==", "base64");
/** What every song plays: a minute of silence. */
const WAV = Buffer.alloc(44 + 60 * 16000);
WAV.write("RIFF", 0), WAV.writeUInt32LE(WAV.length - 8, 4), WAV.write("WAVEfmt ", 8), WAV.writeUInt32LE(16, 16);
WAV.writeUInt16LE(1, 20), WAV.writeUInt16LE(1, 22), WAV.writeUInt32LE(8000, 24), WAV.writeUInt32LE(16000, 28);
WAV.writeUInt16LE(2, 32), WAV.writeUInt16LE(16, 34), WAV.write("data", 36), WAV.writeUInt32LE(WAV.length - 44, 40);

function answer(call, q) {
  const n = (k, or) => Number(q.get(k) ?? or);
  switch (call) {
    case "ping": return {};
    case "getScanStatus": return { scanStatus: { scanning: false, count: N, lastScan: "2026-01-01T00:00:00Z" } };
    case "getMusicFolders": return { musicFolders: { musicFolder: [{ id: 1, name: "Music" }] } };
    case "search3":
      return q.get("query").replaceAll('"', "").trim()
        ? { searchResult3: {} }
        : { searchResult3: { song: some(N, song, n("songOffset", 0), n("songCount", 20)), album: some(albums, album, n("albumOffset", 0), n("albumCount", 20)), artist: some(artists, artist, n("artistOffset", 0), n("artistCount", 20)) } };
    case "getAlbumList2": return { albumList2: { album: some(albums, album, n("offset", 0), n("size", 10)) } };
    case "getArtists": return { artists: { ignoredArticles: "", index: [{ name: "A", artist: some(artists, artist) }] } };
    case "getArtist": return { artist: { ...artist(Number(q.get("id").slice(2))), album: [] } };
    case "getAlbum": { const i = Number(q.get("id").slice(2)); return { album: { ...album(i), song: some(PER_ALBUM, (k) => song(i * PER_ALBUM + k)) } }; }
    case "getPlaylists": return { playlists: { playlist: [{ id: "all", name: "Everything", songCount: N, duration: N * 60, public: false, owner: "admin", created: "2026-01-01T00:00:00Z", changed: "2026-01-01T00:00:00Z" }] } };
    case "getPlaylist": return { playlist: { id: "all", name: "Everything", songCount: N, duration: N * 60, public: false, owner: "admin", created: "2026-01-01T00:00:00Z", changed: "2026-01-01T00:00:00Z", entry: some(N, song) } };
    case "getGenres": return { genres: { genre: words.slice(0, 9).map((value) => ({ value, songCount: 1, albumCount: 1 })) } };
    case "getStarred2": return { starred2: { song: some(N, song).filter((s) => s.starred), album: [], artist: [] } };
    case "getRandomSongs": return { randomSongs: { song: some(N, song, 0, n("size", 10)) } };
    default: return undefined;
  }
}
const server = http.createServer((req, res) => {
  const at = new URL(req.url, "http://x");
  let body = "";
  req.on("data", (d) => (body += d)).on("end", () => {
    const call = at.pathname.replace(/^\/rest\//, "").replace(/\.view$/, "");
    if (call === "getCoverArt") return res.writeHead(200, { "Content-Type": "image/png" }).end(PNG);
    const said = at.pathname.startsWith("/rest/") ? answer(call, new URLSearchParams([...at.searchParams, ...new URLSearchParams(body)])) : undefined;
    if (call === "stream") {
      const [, from = "0", to] = /bytes=(\d+)-(\d*)/.exec(req.headers.range ?? "") ?? [];
      const part = WAV.subarray(Number(from), to ? Number(to) + 1 : undefined);
      return res.writeHead(req.headers.range ? 206 : 200, { "Content-Type": "audio/wav", "Accept-Ranges": "bytes", "Content-Length": part.length, ...(req.headers.range ? { "Content-Range": `bytes ${from}-${Number(from) + part.length - 1}/${WAV.length}` } : {}) }).end(part);
    }
    if (!at.pathname.startsWith("/rest/")) return res.writeHead(404).end();
    res.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify({ "subsonic-response": { status: said ? "ok" : "failed", version: "1.16.1", type: "navidrome", serverVersion: "0.65.0", openSubsonic: true, ...(said ?? { error: { code: 70, message: `no ${call}` } }) } }));
  });
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const free = http.createServer();
await new Promise((r) => free.listen(0, "127.0.0.1", r));
const port = free.address().port;
await new Promise((r) => free.close(r));
const served = spawn("python3", [fileURLToPath(new URL("../serve.py", import.meta.url)), "--port", String(port), "--server", `http://127.0.0.1:${server.address().port}`], { stdio: "ignore" });
const browser = await puppeteer.launch({ executablePath: chrome(), headless: "new", args: ["--mute-audio", "--enable-precise-memory-info"], protocolTimeout: 600000 });
try {
  const page = await browser.newPage();
  page.on("pageerror", (e) => console.log(`pageerror: ${e}`));
  await page.setViewport({ width: 1280, height: 800 });
  for (let i = 0; i < 50 && !(await fetch(`http://localhost:${port}/`).catch(() => null)); i++) await new Promise((r) => setTimeout(r, 100));
  await page.goto(`http://localhost:${port}/`);
  await signIn(page, 60000);
  // The profile opened, the page starts over once; then the library is read.
  const songs = `(async () => (JSON.parse(await window.ask("read", JSON.stringify({ kind: "songs", sort: JSON.parse(await window.ask("song_sort")).name, reversed: false, favorites: false, filter: {} }))).songs ?? []).length)()`;
  let read = 0;
  for (let i = 0; i < 120 && read < Math.min(N, 200); i++) {
    await new Promise((r) => setTimeout(r, 1000));
    read = await page.evaluate(songs).catch(() => 0);
  }
  await new Promise((r) => setTimeout(r, 3000 + N / 5));
  // The longest stretch between two frames since it was last asked.
  await page.evaluate(() => {
    let last = performance.now();
    window.stood = 0;
    const tick = (t) => {
      window.stood = Math.max(window.stood, t - last);
      last = t;
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  });
  const client = await page.createCDPSession();
  const row = (...c) => console.log(c.map((x, i) => String(x).padStart(i ? 11 : -1).padEnd(i ? 0 : 22)).join(""));
  row(`${N} songs`, "drawn ms", "still ms", "elements", "scroll ms", "heap MB");
  const measure = async (what, open, ready, scroller) => {
    if (only && !only.includes(what)) return;
    await page.evaluate(() => (window.stood = 0));
    const took = await page.evaluate(async (o, r) => {
      const from = performance.now();
      new Function(o)();
      const done = new Function(`return ${r}`);
      while (!done()) await new Promise(requestAnimationFrame);
      await new Promise((f) => requestAnimationFrame(() => setTimeout(f)));
      return performance.now() - from;
    }, open, ready);
    await new Promise((r) => setTimeout(r, 1500));
    const still = await page.evaluate(() => { const s = window.stood; window.stood = 0; return s; });
    const elements = await page.evaluate(() => document.querySelectorAll("*").length);
    // Through the list, a screen a frame, then to its end.
    await page.evaluate(async (s) => {
      const el = document.querySelector(s);
      for (let i = 0; i < 60; i++) {
        el.scrollTop += el.clientHeight * 0.8;
        await new Promise(requestAnimationFrame);
      }
      el.scrollTop = el.scrollHeight;
      for (let i = 0; i < 5; i++) await new Promise(requestAnimationFrame);
    }, scroller);
    const scroll = await page.evaluate(() => window.stood);
    await client.send("HeapProfiler.collectGarbage");
    const heap = await page.evaluate(() => performance.memory.usedJSHeapSize / 1e6);
    row(what, took.toFixed(0), still.toFixed(0), elements, scroll.toFixed(0), heap.toFixed(1));
  };
  const go = (h) => `window.nori.page = undefined; location.hash = ${JSON.stringify(h)}`;
  await measure("home", go("#/"), `window.nori.page === "home"`, "main");
  await measure("albums", go("#/albums"), `document.querySelectorAll(".grid .card").length > 0`, "main");
  await measure("songs", go("#/songs"), `document.querySelectorAll(".songs li").length > 0`, "main");
  if (!only || only.includes("songs")) {
    const listed = await page.evaluate(() => Number(document.querySelector(".songs li:not(.gap)").getAttribute("aria-setsize")));
    if (listed <= Math.min(N, 200) && N > 200) throw new Error(`the Songs page stopped at ${listed} songs`);
    console.log(`  listed on the way through: ${listed}`);
  }
  // A song far past the pages read, by Find: until it is listed alone.
  const far = JSON.stringify(name(N - 1, 3));
  await measure("songs: find", `const i = document.querySelector(".page input[type=search]"); i.value = ${far}; i.dispatchEvent(new Event("input", { bubbles: true }))`, `(t => t.length === 1 && t[0].textContent === ${far})(document.querySelectorAll(".songs li .title"))`, "main");
  await measure("artists", go("#/artists"), `document.querySelectorAll(".names li").length > 0`, "main");
  await measure("playlist", go("#/playlist/all"), `document.querySelectorAll(".songs li").length > 0`, "main");
  if (!only || only.includes("playlist")) {
    // The keys that go to the list's ends, from its middle, where neither end is near sight.
    const ends = [];
    for (const key of ["G", "g"]) {
      await page.evaluate(() => { const m = document.querySelector("main"); m.scrollTop = m.scrollHeight / 2; });
      await new Promise((r) => setTimeout(r, 300));
      await page.keyboard.press(key);
      await new Promise((r) => setTimeout(r, 300));
      ends.push(await page.evaluate(() => document.activeElement.closest(".songs li")?.dataset.at));
    }
    if (ends[0] !== String(N - 1)) throw new Error(`G went to ${ends[0]} of ${N} songs`);
    console.log(`  G and g went to: ${ends}`);
  }
  // The playlist played, its queue opened beside.
  await page.evaluate(() => [...document.querySelectorAll("main button")].find((b) => b.getAttribute("aria-label") === "Play" || b.textContent.trim() === "Play").click());
  await page.waitForFunction(async () => JSON.parse(await window.ask("now"))?.playing, { timeout: 60000, polling: 100 }).catch(() => console.log("nothing plays"));
  await measure("queue", `document.querySelector("#bar [data-pane=queue]").click()`, `document.querySelectorAll("#queue .row").length > 0`, "#queue");
  // The next song, and one taken out: every row's place changes.
  await measure("next song", `window.ask("next")`, `document.querySelector("#queue .current")?.dataset.at === "1"`, "#queue");
} finally {
  await browser.close();
  served.kill();
  server.close();
}
