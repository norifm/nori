// A local files profile in headless Chrome, with no server (web/serve.py over web/dist): the welcome's
// local files picked, and its Continue choosing a folder of FLAC files ffmpeg makes; then its albums, their
// covers (a folder's picture and one a file holds), search and a song played from its file; after a
// reload the folder is read again without being asked for, and switching away and back keeps it. A headless browser has no folder picker: a
// folder in the origin's private file system, filled with the files, stands in for the system's. Exits
// non-zero when something is off, and prints what it saw.
//
//   npm --prefix web/check install && node web/check/local.mjs [http://localhost:8080/] [screenshots dir]
//
// CHROME names the browser (chrome.mjs); ffmpeg makes the music.
import { callWorker } from "./fixtures.mjs";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import puppeteer from "puppeteer-core";
import { chrome } from "./chrome.mjs";

const url = process.argv[2] ?? "http://localhost:8080/";
const shots = process.argv[3];
if (shots) fs.mkdirSync(shots, { recursive: true });
const failures = [];
const expect = (ok, what) => ok || failures.push(what);
const report = {};

// Two albums: one with its cover beside it, one whose first file holds its picture.
const music = fs.mkdtempSync(path.join(os.tmpdir(), "nori-local-"));
const ffmpeg = (...a) => execFileSync("ffmpeg", ["-v", "error", "-y", ...a]);
const tone = (rel, hz, tags, picture, seconds = 4) => {
  const out = path.join(music, rel);
  fs.mkdirSync(path.dirname(out), { recursive: true });
  const meta = Object.entries(tags).flatMap(([k, v]) => ["-metadata", `${k}=${v}`]);
  const art = picture ? ["-i", picture, "-map", "0:a", "-map", "1:v", "-c:v", "png", "-disposition:v", "attached_pic"] : [];
  ffmpeg("-f", "lavfi", "-i", `sine=frequency=${hz}:duration=${seconds}`, ...art, ...meta, out);
};
const picture = (out, color) => ffmpeg("-f", "lavfi", "-i", `color=c=${color}:s=300x300`, "-frames:v", "1", out);
fs.mkdirSync(path.join(music, "Ann/First"), { recursive: true });
picture(path.join(music, "Ann/First/cover.jpg"), "0xc0392b");
picture(path.join(music, "held.png"), "0x2e86c1");
const ann = { artist: "Ann", album_artist: "Ann", album: "First", date: "1997", genre: "Jazz" };
tone("Ann/First/01.flac", 440, { ...ann, title: "Opening", track: "1" });
tone("Ann/First/02.flac", 550, { ...ann, title: "Closing", track: "2" });
tone("Cy/Hits/01.flac", 660, { title: "Up", artist: "Cy", album: "Hits", track: "1" }, path.join(music, "held.png"));
tone("Cy/Hits/02.flac", 770, { title: "Down", artist: "Cy", album: "Hits", track: "2" });
// The local server's "Far Song One" (tools/dev-server.sh), another recording of it: 4 s, not 190.
tone("Nori E2E Two/Far Side/01.flac", 330, { title: "Far Song One", artist: "Nori E2E Two", album_artist: "Nori E2E Two", album: "Far Side", track: "1" });
fs.rmSync(path.join(music, "held.png"));
const files = [];
const walk = (dir) => fs.readdirSync(dir, { withFileTypes: true }).forEach((e) => (e.isDirectory() ? walk(path.join(dir, e.name)) : files.push(path.relative(music, path.join(dir, e.name)))));
walk(music);

const browser = await puppeteer.launch({
  executablePath: chrome(),
  headless: "new",
  args: ["--no-sandbox", "--autoplay-policy=no-user-gesture-required", "--mute-audio", "--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream"],
});
const page = await browser.newPage();
await page.setViewport({ width: 1280, height: 800 });
const logs = [];
page.on("pageerror", (e) => logs.push(`pageerror: ${e}`));
page.on("console", (m) => m.type() === "error" && logs.push(`console: ${m.text()}`));
page.on("workercreated", (w) => w.on("console", (m) => m.type() !== "log" && logs.push(`worker ${m.type()}: ${m.text()}`)));
// The system's picker: the folder "Music" of the origin's private file system.
await page.evaluateOnNewDocument(() => {
  // Observe the browser's real sink on the playback context, including a return to the default.
  const Audio = window.AudioContext;
  window.AudioContext = class extends Audio {
    constructor(options) {
      super(options);
      window.playbackContext = this;
    }
  };
  window.showDirectoryPicker = async () => (await navigator.storage.getDirectory()).getDirectoryHandle("Music");
});
const ask = callWorker.bind(null, page);
const read = (q) => page.evaluate((query) => window.read(query), q);
const shot = async (name) => shots && (await page.screenshot({ path: path.join(shots, `${name}.png`) }));
/** Plays `songs` from `index`, as a page hands them over. */
const play = (songs, index = 0) => page.evaluate((songs, index) => window.ask("play", window.pack(songs), index, false, "", ""), songs, index);
const settle = () => new Promise((r) => setTimeout(r, 800));
/** Until `f` (run in the page) is true, `ms` at most. */
const until = (f, ms = 30000, ...a) => page.waitForFunction(f, { timeout: ms, polling: 250 }, ...a);
const playForMetadata = async (song) => {
  await play([song]);
  await until((title) => navigator.mediaSession.metadata?.title === title, 10000, song.title);
  await ask("pause");
};
const mediaCoverMatches = async (song) => {
  await until(() => navigator.mediaSession.metadata?.artwork.length, 5000).catch(() => {});
  return page.evaluate(async (cover) => {
    const src = navigator.mediaSession.metadata?.artwork[0]?.src;
    if (!src?.startsWith("blob:")) return false;
    if (cover.startsWith("blob:")) return src === cover;
    const expected = await window.ask("held_cover", cover);
    const bytes = new Uint8Array(await (await fetch(src)).arrayBuffer());
    return bytes.length > 0 && bytes.length === expected?.length && bytes.every((b, i) => b === expected[i]);
  }, song.cover);
};

await page.goto(url, { waitUntil: "load" });
await until(() => document.querySelector("#welcome"));
// A server can be chosen and left without adding a profile. No credentials from
// the default server form should be suggested to a different provider.
for (const kind of ["subsonic", "jellyfin"]) {
  expect(await page.$eval(`#welcome [data-kind=${kind}] use`, (icon, id) => icon.getAttribute("href") === `#i-${id}` && icon.getBBox().width > 0, kind), `${kind} has its own visible source icon`);
}
await page.click("#welcome [data-kind=jellyfin]");
await until(() => document.querySelector("#welcome-continue:enabled"));
await page.click("#welcome-continue");
await until(() => document.querySelector("#login"));
expect(await page.$eval("#login", (f) => f.innerText.includes("Quick Connect") && [...f.querySelectorAll("input")].every((field) => !field.value)), "Jellyfin offers Quick Connect with blank credentials");
await page.click("#login button[type=button]");
await until(() => document.querySelector("#welcome [data-kind=jellyfin]"));
await page.click("#welcome [data-kind=jellyfin]");
await until(() => document.querySelector("#welcome-continue:disabled"));
// The folder the picker gives, filled with the music.
for (const rel of files) {
  const bytes = fs.readFileSync(path.join(music, rel)).toString("base64");
  await page.evaluate(async (p, b) => {
    let dir = await (await navigator.storage.getDirectory()).getDirectoryHandle("Music", { create: true });
    const parts = p.split("/");
    for (const d of parts.slice(0, -1)) dir = await dir.getDirectoryHandle(d, { create: true });
    const w = await (await dir.getFileHandle(parts.at(-1), { create: true })).createWritable();
    await w.write(Uint8Array.from(atob(b), (c) => c.charCodeAt(0)));
    await w.close();
  }, `Music/${rel}`.split("/").slice(1).join("/"), bytes);
}

// The welcome: local files picked, and Continue asks for the folder in the same press.
await page.click("#welcome [data-kind=local]");
await settle();
await shot("web-welcome");
await page.click("#welcome-continue");
await until(() => window.nori.page === "home" || document.querySelector("#setup-skip, #setup-start"), 60000);
if (await page.$("#setup-preview")) {
  const options = await page.$$eval("#setup [data-answer]", (rows) => rows.map((r) => r.dataset.answer));
  expect(options.join() === "NoMixing,AutoMix", "one AutoMix choice at first run");
  await page.click('[data-answer="AutoMix"]');
  await until(async () => document.querySelector("#setup-preview .beat") && window.unpack(await window.ask("settings", "autoMix")).autoMix === "DJ");
  await shot("web-setup-automix");
  await page.click("#setup-continue");
  await until(() => document.querySelector("#setup-back"));
  await page.click("#setup-back");
  await until(() => document.querySelector('[data-answer="AutoMix"][aria-pressed="true"]'));
  await page.click('[data-answer="NoMixing"]');
  await until(async () => !document.querySelector("#setup-preview .beat") && window.unpack(await window.ask("settings", "autoMix")).autoMix === "OFF");
}
while (await page.$("#setup-skip")) await page.click("#setup-skip");
if (await page.$("#setup-start")) await page.click("#setup-start");
const profiles = await ask("profiles");
const open = profiles.list.find((p) => p.on);
report.profile = open && { kind: open.kind, label: open.label };
expect(open?.kind === "local" && open.label === "Music", "the folder's profile is open, called after it");

// Its library, once read.
await until(async () => (await window.read({ kind: "albums", sort: "alphabeticalByName", size: 50, offset: 0 })).albums?.length === 3, 60000).catch(() => {});
const albums = (await read({ kind: "albums", sort: "alphabeticalByName", size: 50, offset: 0 })).albums ?? [];
report.albums = albums.map((a) => `${a.name} by ${a.artist}`);
expect(albums.map((a) => a.name).join() === "Far Side,First,Hits", "the albums are read");
const covers = await page.evaluate(async (list) => Promise.all(list.map(async (a) => {
  if (a.cover?.startsWith("blob:")) return (await (await fetch(a.cover)).blob()).size;
  // One inside a music file is read by the worker as it comes into sight.
  return a.cover?.startsWith("nori-file:") ? ((await window.ask("held_cover", a.cover))?.length ?? 0) : 0;
})), albums);
report.coverBytes = covers;
expect(covers[1] > 100 && covers[2] > 100, "each album's cover shows: the folder's picture and the file's");
const first = await read({ kind: "album", id: albums[1]?.id });
report.first = first.songs?.map((s) => s.title);
expect(first.songs?.map((s) => s.title).join() === "Opening,Closing", "an album's songs in their order");
const found = await page.evaluate(async () => window.unpack(await window.ask("search_typed", "closing")));
expect(JSON.stringify(found).includes("Closing"), "search finds a song by its title");

await page.evaluate(() => (location.hash = "#/albums/alphabeticalByName"));
await until(() => window.nori.page === "albums");
await until(() => [...document.querySelectorAll(".grid .card img")].filter((i) => i.complete && i.naturalWidth > 0).length === 3, 15000).catch(() => {});
await settle();
await shot("web-albums");
await page.evaluate((id) => (location.hash = `#/album/${id}`), albums[1]?.id);
await until(() => window.nori.page === "album");
await settle();
await shot("web-album");

// A song played from its file.
await play(first.songs ?? []);
await until(async () => ((await window.nori.heard?.())?.seconds ?? 0) >= 2, 30000).catch(() => {});
const heard = await page.evaluate(async () => (await window.nori.heard?.()) ?? null);
report.heardS = heard?.seconds;
expect((heard?.seconds ?? 0) >= 2, "the song plays from its file");
await ask("pause").catch(() => {});

// A speaker choice belongs to the existing playback context. Devices stays docked and nothing
// moves when the output list opens, when Escape closes it or when a named output disappears.
await page.click("#bar [data-pane=devices]");
const local = '#side.sidebar #devices [data-device=""]';
await page.waitForSelector(local);
await settle();
expect(!(await page.$("#audio-output")), "the browser has one row for playback and speaker selection");
await shot("web-local");
const sink = await page.evaluate(async () => (await navigator.mediaDevices.enumerateDevices()).find((d) => d.kind === "audiooutput" && d.label && d.deviceId && d.deviceId !== "default")?.toJSON());
if (sink && await page.evaluate(() => typeof AudioContext.prototype.setSinkId === "function")) {
  const position = () => page.$eval(local, (el) => JSON.stringify(el.getBoundingClientRect()));
  const start = await position();
  await page.click(local);
  await page.waitForSelector('.popover [role="menuitemradio"]');
  await shot("web-dropdown");
  expect(await position() === start, "the output picker leaves its anchor in place");
  await page.keyboard.press("Escape");
  expect(await page.$(`${local}:focus`) && !(await page.$(".popover")), "Escape returns to this browser's row");
  await page.click(local);
  await page.click('.popover [role="menuitemradio"]:nth-child(2)');
  await until((id) => window.playbackContext.sinkId === id, 10000, sink.deviceId);
  expect(await page.$eval(local, (el, label) => el.textContent.includes(label), sink.label), "the chosen speaker is named on this browser's row");
  await shot("web-selected");
  await page.click("#side [data-pane=queue]");
  await page.evaluate(() => {
    // Chromium's virtual hardware cannot be unplugged. Report its removal while Devices is closed.
    const media = navigator.mediaDevices;
    const enumerate = media.enumerateDevices.bind(media);
    media.enumerateDevices = async () => (await enumerate()).filter((d) => d.deviceId !== window.playbackContext.sinkId);
    media.dispatchEvent(new Event("devicechange"));
  });
  await until(() => window.playbackContext.state === "suspended", 10000);
  await page.click("#side [data-pane=devices]");
  await page.waitForSelector('#devices [role="status"]');
  expect(await page.evaluate(() => !!window.playbackContext.sinkId), "losing a speaker does not select the default");
  await page.click(local);
  await page.click('.popover [role="menuitemradio"]');
  await until(() => window.playbackContext.sinkId === "", 10000);
  await page.evaluate(() => { delete navigator.mediaDevices.enumerateDevices; });
}
await page.keyboard.press("Escape");
await page.waitForSelector("#devices", { hidden: true });

// The add-profile dialog offers both kinds.
await page.evaluate(() => (location.hash = "#/settings/Servers"));
await until(() => document.querySelector("#add-profile-row"));
await page.click("#add-profile-row");
await until(() => document.querySelector("#add-profile [data-kind=local]"));
await settle();
await shot("web-add-profile");
await page.keyboard.press("Escape");

// Another visit: the folder kept is read again at once.
await page.goto(url, { waitUntil: "load" });
await until(() => window.nori?.page === "home", 60000);
await until(async () => (await window.ask("local_waits")) == null, 15000).catch(() => {});
expect((await ask("local_waits")) == null && !(await page.$("#folder-again")), "the folder is read again without asking");
const before = (await page.evaluate(async () => (await window.nori.heard?.()) ?? null))?.seconds ?? 0;
await play(first.songs ?? [], 1);
await until(async (b) => ((await window.nori.heard?.())?.seconds ?? 0) >= b + 2, 30000, before).catch(() => {});
const again = (await page.evaluate(async () => (await window.nori.heard?.()) ?? null))?.seconds ?? 0;
report.heardAgainS = again - before;
expect(again - before >= 2, "after a reload its songs play from their files");
const hits = await read({ kind: "album", id: albums[2].id });
await playForMetadata(hits.songs[0]);
report.standaloneArt = await mediaCoverMatches(hits.songs[0]);
expect(report.standaloneArt, "Media Session shows the file's picture in a standalone folder");

// A group of the folder and the local server (web/serve.py passes /rest/ on to it): the two recordings of
// "Far Song One" look alike, so each names its member on its cover, in the worker's answer and drawn.
await ask("login", `${new URL(url).origin}/.`, "admin", "admin");
const server = (await ask("profiles")).list.find((p) => p.on);
// Back to the folder's profile from the server's: its folder is still handed, not asked for or walked again.
await ask("profile_open", open.id);
expect((await ask("local_waits")) == null, "switching back to the folder's profile keeps its folder");
await ask("group_new", "Both");
const group = (await ask("profiles")).list.find((p) => p.kind === "group" && p.label === "Both").id;
const into = { group, before: null };
await ask("profile_place", open.id, into, []);
await ask("profile_place", server.id, into, []);
await ask("profile_open", group);
// Made through the worker, not the page: a start over the saved group, so the page knows its members.
await page.goto(url, { waitUntil: "load" });
await until(() => window.nori.page === "home", 60000);
const alike = await until(async () => {
  await window.ask("search_typed", "far song one");
  const v = window.unpack(await window.ask("search_ask", "far song one"));
  const far = v?.songs?.filter((s) => s.title === "Far Song One") ?? [];
  return far.length === 2 && far.map((s) => ({ source: s.source }));
}, 60000).then((h) => h.jsonValue()).catch(() => []);
report.lookalike = alike;
expect(alike.length === 2 && alike.every((s) => s.source) && alike[0].source !== alike[1].source, "two members' look-alike songs each name their member");
await page.evaluate(() => (location.hash = "#/search/far%20song%20one"));
await until(() => window.nori.page === "search");
// All's view: one of them may be the top result, the other in the songs beside it.
const drawn = await until(() => {
  const shown = [...document.querySelectorAll("#search-top, #main .few li, #main .songs li")].filter((e) => e.querySelector(".title")?.textContent === "Far Song One");
  return shown.length === 2 && shown.map((e) => e.querySelector(".source")?.dataset.source ?? "");
}, 30000).then((h) => h.jsonValue()).catch(() => []);
report.lookalikeDrawn = drawn;
expect(drawn.length === 2 && drawn.every(Boolean) && drawn[0] !== drawn[1], "each look-alike's cover, the top result's too, carries its member's mark");
await settle();
await shot("web-lookalike");

// A second folder, another local member of the group, handed over and read: each member's index keeps its
// own folder's songs, the first's untouched by the second's files.
const otherArt = path.join(music, "other.png");
picture(otherArt, "0x76b947");
const otherFiles = ["Other", "Return"].map((album, i) => {
  const file = `Zed/${album}/01.flac`;
  tone(file, 880 + i * 110, { title: `${album} Song`, artist: "Zed", album, track: "1" }, otherArt);
  return { path: file, bytes: fs.readFileSync(path.join(music, file)).toString("base64") };
});
// The same file as track three of Alpha Waves' First Light in tools/dev-server.sh.
const copy = "Alpha Waves/First Light/03 - Track 3.flac";
tone(copy, 275, { title: "Track 3 of First Light", artist: "Alpha Waves", album_artist: "Alpha Waves", album: "First Light", track: "3", date: "2003", genre: "Test" }, null, 49);
const other = await ask("new_profile_id");
await ask("add_local", other, "Other");
await ask("profile_place", other, into, []);
await ask("profile_open", group);
const copyBytes = fs.readFileSync(path.join(music, copy));
await page.evaluate(async (id, entries, path, data) => {
  const files = entries.map(({ path, bytes }) => {
    const file = new File([Uint8Array.from(atob(bytes), (c) => c.charCodeAt(0))], "01.flac");
    return { path, size: file.size, modified: 1, file };
  });
  const handle = await (await navigator.storage.getDirectory()).getFileHandle("copy.flac", { create: true });
  const writer = await handle.createWritable();
  await writer.write(Uint8Array.from(atob(data), (c) => c.charCodeAt(0)));
  await writer.close();
  const file = await handle.getFile();
  files.push({ path, size: file.size, modified: file.lastModified, file });
  await window.ask("local_files", id, files);
}, other, otherFiles, copy, copyBytes.toString("base64"));
await ask("sync_index").catch(() => {});
// A seeded server can put the matching recording beyond the first page.
const songs = [];
for (;;) {
  const page = await read({ kind: "songs", sort: "TITLE", offset: songs.length });
  songs.push(...page.songs);
  if (page.exhausted || !page.songs.length) break;
}
const titlesOf = (member) => songs.filter((s) => s.source === member).map((s) => s.title).sort();
const ownTitles = titlesOf(open.id);
const otherTitles = titlesOf(other);
report.members = { own: ownTitles, other: otherTitles };
expect(ownTitles.includes("Opening") && !ownTitles.includes("Other Song"), "a local member keeps its own folder's songs when another member's folder is read");
expect(otherTitles.join() === "Other Song,Return Song", "the other local member reads its own folder alone");

// Keep a real picture reply until the song has changed. Only this call waits.
const delayCover = (song) => page.evaluate((cover) => {
  delete window.releaseCover;
  const post = Worker.prototype.postMessage;
  Worker.prototype.postMessage = function (message, ...rest) {
    if (message.call === "held_cover" && message.args[0] === cover) {
      Worker.prototype.postMessage = post;
      const receive = this.onmessage;
      this.onmessage = (event) => {
        if (event.data.id !== message.id) return receive.call(this, event);
        this.onmessage = receive;
        window.releaseCover = () => receive.call(this, event);
      };
    }
    return post.call(this, message, ...rest);
  };
}, song.cover);

const embedded = songs.find((s) => s.source === other && s.title === "Other Song");
const opening = songs.find((s) => s.source === open.id && s.title === "Opening");
await delayCover(embedded);
await playForMetadata(embedded);
await until(() => !!window.releaseCover);
expect(await page.evaluate(() => !navigator.mediaSession.metadata.artwork.length), "the song title appears while its picture is pending");
await playForMetadata(opening);
await page.evaluate(() => window.releaseCover());
report.afterLateCover = await page.evaluate(() => navigator.mediaSession.metadata?.title);
expect(report.afterLateCover === opening.title && await mediaCoverMatches(opening), "a late cover cannot replace another member's Media Session metadata");
await playForMetadata(embedded);
report.groupedArt = await mediaCoverMatches(embedded);
expect(report.groupedArt, "Media Session shows the file's picture in a group");

// Both visits share the pending read. Publishing twice would leave the first blob URL unrevoked.
const returning = songs.find((s) => s.source === other && s.title === "Return Song");
await delayCover(returning);
await playForMetadata(returning);
await until(() => !!window.releaseCover);
await playForMetadata(opening);
await playForMetadata(returning);
report.published = await page.evaluate(async () => {
  const Metadata = window.MediaMetadata;
  let published = 0;
  window.MediaMetadata = class extends Metadata {
    constructor(data) {
      super(data);
      if (this.artwork.length) published++;
    }
  };
  window.releaseCover();
  await new Promise(requestAnimationFrame);
  window.MediaMetadata = Metadata;
  return published;
});
expect(await mediaCoverMatches(returning), "returning to a song before its cover arrives still shows its picture");
expect(report.published === 1, "only the latest visit publishes a Media Session artwork URL");

// Play the group's one server entry with streaming blocked, then remove its copy without a rescan.
const matches = songs.filter((s) => s.artist === "Alpha Waves" && s.title === "Track 3 of First Light");
expect(matches.length === 1 && matches[0].source === server.id, "the group shows the server's song once");
await ask("setting", "autoFill", "OFF");
const streams = [];
let removed = false;
await page.setRequestInterception(true);
page.on("request", (r) => {
  const url = new URL(r.url());
  if (url.pathname !== "/rest/stream") return r.continue();
  streams.push(url.searchParams.get("id"));
  if (!removed) return r.abort();
  return r.respond({ status: 200, contentType: "audio/flac", body: copyBytes });
});
const playCopy = async () => {
  const start = (await page.evaluate(() => window.nori.heard()))?.seconds ?? 0;
  await play(matches);
  await until(async (b) => ((await window.nori.heard())?.seconds ?? 0) >= b + 2, 30000, start).catch(() => {});
  const played = (await page.evaluate(() => window.nori.heard()))?.seconds ?? 0;
  await ask("pause");
  return { heardS: played - start, streams: streams.splice(0) };
};
report.copy = await playCopy();
expect(report.copy.heardS >= 2 && !report.copy.streams.length, "the server song plays from the browser folder without streaming");
// The worker still has the File. Only reading it reveals that the underlying file is gone.
await page.evaluate(async () => (await navigator.storage.getDirectory()).removeEntry("copy.flac"));
removed = true;
report.removed = await playCopy();
expect(report.removed.heardS >= 2 && report.removed.streams[0] === matches[0]?.id, "the same server song streams after its copy was deleted");

report.logs = logs;
console.log(JSON.stringify(report, null, 2));
await browser.close();
fs.rmSync(music, { recursive: true, force: true });
if (failures.length) {
  console.error(`failed:\n  ${failures.join("\n  ")}`);
  process.exit(1);
}
console.log("ok");
