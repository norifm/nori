// The plugin host in headless Chrome, against web/serve.py and the local Navidrome: nothing of it loads with
// no plugin; each listed plugin offers its install, or is greyed with its reasons; orbit installs from the
// repo, shows its rows, changes the samples the AudioWorklet plays, survives a reload and goes on Remove;
// playback sets the engine's speed through an override; moving-covers reaches Apple through the server for
// a song of a real album (tools/dev-server.sh seeds one) and its loop plays in a <video>. A plugin the
// browser can't install is skipped, its reasons printed.
//
//   node web/check/plugins.mjs [http://localhost:8099/]
//   NORI_INDEX=index.json node web/check/plugins.mjs ...   (the repo's index read from this file)
//
// The web reads only the official repo; without NORI_INDEX the check serves it with nori-dev-plugins'
// plugins added, where orbit and playback live.
import fs from "node:fs";
import puppeteer from "puppeteer-core";
import { chrome } from "./chrome.mjs";
import { album } from "./fixtures.mjs";
import { signIn } from "./signin.mjs";

const url = process.argv[2] ?? "http://localhost:8099/";
const browser = await puppeteer.launch({ executablePath: chrome(), headless: "new", args: ["--no-sandbox", "--autoplay-policy=no-user-gesture-required", "--mute-audio"] });
const page = await browser.newPage();
await page.setViewport({ width: 1280, height: 800 });
const fetched = [];
const index = process.env.NORI_INDEX && fs.readFileSync(process.env.NORI_INDEX, "utf8");
const repos = ["nori-plugins", "nori-dev-plugins"].map((r) => `https://raw.githubusercontent.com/norifm/${r}/main/index.json`);
const served = index || JSON.stringify({ plugins: (await Promise.all(repos.map(async (u) => (await (await fetch(u)).json()).plugins))).flat() });
/** The page's server has no plugin route: a static host. */
let noProxy = false;
await page.setRequestInterception(true);
page.on("request", (r) => {
  fetched.push(r.url());
  if (r.url() === repos[0]) return r.respond({ status: 200, contentType: "application/json", headers: { "Access-Control-Allow-Origin": "*" }, body: served });
  if (noProxy && r.url().includes("/plugin-http")) return r.respond({ status: 404, body: "" });
  r.continue();
});
page.on("pageerror", (e) => console.log(`  pageerror: ${e}`));
page.on("console", (m) => {
  if (m.type() === "error" || m.text().startsWith("[fm.nori") || m.text().includes("plugin")) console.log(`  ${m.type()}: ${m.text().slice(0, 300)}`);
});

let failures = 0;
function check(what, ok, seen = "") {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}${seen === "" ? "" : `: ${typeof seen === "string" ? seen : JSON.stringify(seen)}`}`);
  if (!ok) failures++;
}
const ask = (call, ...args) => page.evaluate((c, a) => window.ask(c, ...a), call, args);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const heard = () => ask("heard");
const hostLoaded = () => fetched.filter((u) => /js-component-bindgen|\/(install|runner|hls)-/.test(u)).map((u) => u.split("/").pop());
const hash = (h) => page.evaluate((x) => (location.hash = x), h);
const clickText = (selector) => page.$eval(selector, (e) => e.click());
const get = (id) => `#/settings/Plugins/get`;
/** Whether plugin `id` is on, as the host says. */
const isOn = (id) => page.evaluate((x) => window.plugins.find(x)?.on, id);

async function start() {
  await page.goto(url, { waitUntil: "load" });
  await signIn(page);
}

async function play(name = "Long Album", artist = "Nori E2E") {
  await hash(`#/album/${(await album(page, name, artist)).id}`);
  await page.waitForSelector(".songs li .play");
  await wait(400);
  await (await page.$$(".songs li .play"))[0].click();
  await page.waitForFunction(async () => ((await window.nori.heard?.())?.seconds ?? 0) > 1, { timeout: 60000 });
  // The library's quiet tracks say nothing of a stage.
  for (let tries = 0; name === "Long Album" && tries < 6 && (await heard()).peak < 0.01; tries++) {
    console.log('  silent:', await page.evaluate(() => window.nori.page + ' ' + JSON.stringify(document.querySelector('#bar')?.innerText?.slice(0, 60))));
    await ask("next");
    await wait(4000);
  }
}

const plugins = "#/settings/Plugins";
/** Settings › Plugins, fresh, its list showing. */
const listed = async () => {
  await hash("#/home");
  await wait(300);
  await hash(plugins);
};
await start();
await wait(800);
check("no plugin: nothing of the host is fetched", hostLoaded().length === 0, hostLoaded());
check("no plugin: the host's generator isn't precached", !(await page.evaluate(async () => (await (await fetch("sw.js")).text()).match(/js-component-bindgen|runner-/))));

await hash(get());
await page.waitForSelector("[data-plugin]", { timeout: 20000 });
const offers = await page.$$eval("[data-plugin]", (rows) => rows.map((e) => ({ id: e.dataset.plugin, fit: e.dataset.fit, greyed: e.classList.contains("off"), why: [...e.querySelectorAll(".why")].map((w) => w.textContent), install: !!e.querySelector("[data-install]") })));
for (const o of offers) {
  if (o.fit === "Blocked") check(`${o.id} is greyed with its reasons`, o.greyed && o.why.length > 0 && !o.install, o.why);
  else check(`${o.id} offers its install`, !o.greyed && o.install, o.fit);
}
// A provider and a cast plugin can't run in a browser.
for (const id of [...(index ? ["fm.nori.speaker"] : []), "fm.nori.youtube-music"]) check(`${id} is blocked`, offers.find((o) => o.id === id)?.fit === "Blocked");
console.log("a browser can install:", JSON.stringify(offers.filter((o) => o.install).map((o) => o.id)));

/** Whether the list offers `id`'s install; when it doesn't, why. */
function installs(id) {
  const o = offers.find((x) => x.id === id);
  check(`${id} is listed`, !!o);
  if (o && !o.install) console.log(`skip ${id}: a browser can't install it: ${o.why.join("; ")}`);
  return !!o?.install;
}
const installed = [];

/** Installs `id` from the browser: its sheet says what it may do, and it lands on. */
async function install(id) {
  await hash(get());
  await page.waitForSelector(`[data-plugin="${id}"] [data-install]`, { timeout: 20000 });
  await clickText(`[data-plugin="${id}"] [data-install]`);
  await page.waitForSelector("#confirm-yes", { timeout: 60000 });
  await clickText("#confirm-yes");
  await page.waitForSelector(`[data-plugin="${id}"] [data-up-to-date]`, { timeout: 60000 });
  check(`${id} is on once installed`, await isOn(id));
  installed.push(id);
}

const open = async (id) => {
  await listed();
  await page.waitForSelector(`[data-installed="${id}"]`, { timeout: 20000 });
  await clickText(`[data-installed="${id}"]`);
  await page.waitForSelector(`[data-plugin-page="${id}"]`);
};

if (installs("fm.nori.orbit")) {
  await install("fm.nori.orbit");
  check("the generator came with the install", hostLoaded().some((f) => f.includes("js-component-bindgen")), hostLoaded());
  await open("fm.nori.orbit");
  const rows = await page.$$eval("[data-row]", (r) => r.map((e) => e.dataset.row));
  check("orbit's page shows its rows", rows.length > 0, rows);
  const shownPage = await page.$eval(".page", (e) => e.innerText);
  check("its page says what it is and may do", /Versions/i.test(shownPage) && /It may/i.test(shownPage), shownPage.slice(0, 120));

  await play();
  await wait(6000);
  const on = await heard();
  check("orbit changes the samples the worklet plays", on.staged > 10000 && on.moved > 1 && on.stagedPeak[0] !== on.stagedPeak[1], { staged: on.staged, moved: on.moved, peak: on.stagedPeak });

  await page.reload({ waitUntil: "load" });
  await start();
  await wait(800);
  check("a reload starts it again", hostLoaded().length > 0 && (await page.evaluate(() => !!window.plugins)), "");
  await play();
  await wait(6000);
  const back = await heard();
  check("orbit plays after the reload", back.staged > 10000 && back.moved > 1, { staged: back.staged, moved: back.moved, peak: back.stagedPeak });

  await open("fm.nori.orbit");
  await clickText("[data-plugin-on]");
  await wait(500);
  const [a, b] = [await heard(), (await wait(1500), await heard())];
  check("off, it stops touching the sound", a.staged === b.staged, [a.staged, b.staged]);
}

if (installs("fm.nori.playback")) {
  await install("fm.nori.playback");
  await play();
  await wait(800);
  /** How much of the song passes in 3 s of the clock, and the pace the session says. */
  const paced = async () => {
    const now = async () => JSON.parse(await ask("now"));
    const a = await now();
    await wait(3000);
    const b = await now();
    return { pace: b.pace, passed: (b.positionMs - a.positionMs) / 3000 };
  };
  const setSpeed = (v) => page.evaluate((v) => { const p = window.plugins; return p.setRow("fm.nori.playback", p.find("fm.nori.playback").plugin.rows.find((r) => r.id === "speed"), v); }, v);
  await setSpeed(1.5);
  await wait(1500);
  const fast = await paced();
  check("speed reaches the engine", Math.abs(fast.pace - 1.5) < 0.01 && Math.abs(fast.passed - 1.5) < 0.2, fast);
  await page.reload({ waitUntil: "load" });
  await start();
  await wait(800);
  await play();
  await wait(1500);
  const after = await paced();
  check("speed stays after a reload", Math.abs(after.pace - 1.5) < 0.01, after);
  await open("fm.nori.playback");
  await clickText("[data-plugin-on]");
  await wait(1500);
  const plain = await paced();
  check("off, nori's own speed is back", Math.abs(plain.pace - 1) < 0.01 && Math.abs(plain.passed - 1) < 0.2, plain);

  // Only a row change writes this override. A plugin that sets it again in start would hide a lost layer.
  const id = "test.saved-speed";
  const row = { id: "speed", kind: "Level", numeric: true, default: 1 };
  const plugin = { id, name: "Saved speed", version: "1", points: ["lifecycle"], net: [], rows: [row], overrides: ["playback.speed"] };
  const code = { cores: {}, js: `export function instantiate(_, imports) {
    return { lifecycle: { start() {}, changed(row, value) { imports["nori:plugin/settings"].override([["playback.speed", value]]); } } };
  }` };
  const paceIs = (pace) => page.waitForFunction(async (v) => Math.abs(JSON.parse(await window.ask("now")).pace - v) < 0.01,
    { timeout: 5000, polling: 100 }, pace).then(() => true, () => false);
  await page.evaluate((pack) => window.plugins.install(pack), { plugin, code });
  await page.evaluate((id, row) => window.plugins.setRow(id, row, 1.5), id, row);
  check("changing the row overrides speed", await paceIs(1.5));
  await page.evaluate((id) => window.plugins.setOn(id, false), id);
  check("switching off restores normal speed", await paceIs(1));
  await page.evaluate((id) => window.plugins.setOn(id, true), id);
  check("switching back on restores speed without a reload", await paceIs(1.5));
  await page.evaluate(() => window.plugins.setAllOff(true));
  check("switching all plugins off restores normal speed", await paceIs(1));
  // Hold the next worker in startup until we see the first one's override.
  const slow = "test.slow";
  const stalled = {
    plugin: { ...plugin, id: slow, overrides: [], rows: [] },
    code: { cores: {}, js: "export function instantiate() { return new Promise(() => {}); }" },
  };
  await page.evaluate((pack) => window.plugins.install(pack), stalled);
  const starting = page.evaluate(() => window.plugins.setAllOff(false));
  await page.waitForFunction((id) => !!window.plugins.runningOf(id), {}, slow);
  check("switching all plugins on restores speed while another plugin is starting", await paceIs(1.5));
  await page.evaluate((id) => window.plugins.remove(id), slow);
  await starting;
  await page.evaluate((pack) => window.plugins.install(pack), { plugin: { ...plugin, version: "2", overrides: [] }, code });
  check("an update that drops the speed override restores normal speed", await paceIs(1));
  await page.evaluate((pack) => window.plugins.install(pack), { plugin: { ...plugin, version: "3" }, code });
  check("an update that declares speed again restores its saved value", await paceIs(1.5));

  // This time the switch is waiting on the first plugin while the second becomes a worklet-only stage.
  await page.evaluate(() => window.plugins.setAllOff(true));
  await page.evaluate((pack) => window.plugins.install(pack), stalled);
  await page.evaluate((id) => window.plugins.move(id, -1), slow);
  const resuming = page.evaluate(() => window.plugins.setAllOff(false));
  await page.waitForFunction((id) => !!window.plugins.runningOf(id), {}, slow);
  await page.evaluate((pack) => window.plugins.install(pack), {
    plugin: { ...plugin, version: "4", stage: true, points: ["sound-stage", "lifecycle"], overrides: [], rows: [] },
    code: { cores: {}, js: `export function instantiate() {
      return { lifecycle: { start() {} }, soundStage: { configure() {}, process(samples) { return samples; } } };
    }` },
  });
  await page.evaluate((id) => window.plugins.remove(id), slow);
  await resuming;
  const running = await page.evaluate((id) => !!window.plugins.runningOf(id), id);
  check("resuming startup leaves the replaced worker and its speed override off", !running && await paceIs(1));

  // The old switch was off. The pending loop must not stop an enabled replacement either.
  await page.evaluate((id) => window.plugins.setOn(id, false), id);
  await page.evaluate(() => window.plugins.setAllOff(true));
  await page.evaluate((pack) => window.plugins.install(pack), stalled);
  await page.evaluate((id) => window.plugins.move(id, -1), slow);
  const enabling = page.evaluate(() => window.plugins.setAllOff(false));
  await page.waitForFunction((id) => !!window.plugins.runningOf(id), {}, slow);
  await page.evaluate((pack) => window.plugins.install(pack), { plugin: { ...plugin, version: "5" }, code });
  await page.evaluate((id) => window.plugins.setOn(id, true), id);
  await page.evaluate((id) => window.plugins.remove(id), slow);
  await enabling;
  const enabled = await page.evaluate((id) => !!window.plugins.runningOf(id), id);
  check("resuming startup leaves the enabled replacement running", enabled && await paceIs(1.5));
  await page.evaluate((id) => window.plugins.remove(id), id);
}

const movingCovers = "fm.nori.moving-covers";
let coverSong;
async function reopenPlayer(what, moving) {
  await page.click("#bar .art");
  await page.waitForSelector("#full .art .cover");
  const shown = moving
    ? await page.waitForFunction(() => document.querySelector("video[data-sleeve]")?.currentTime > 0, { timeout: 30000 }).catch(() => null)
    : !(await page.$("[data-sleeve]"));
  const same = await page.evaluate((key) => window.player.song?.key === key, coverSong);
  check(what, same && !!shown);
  await page.click("#full .close");
  await page.waitForSelector("#full", { hidden: true });
}

if (installs(movingCovers)) {
  await install(movingCovers);
  await wait(1500);
  await play("Midnights (Deluxe)", "Taylor Swift");
  await page.click("#bar .art");
  await page.waitForSelector("video[data-sleeve]", { timeout: 20000 }).catch(() => {});
  await page.waitForFunction(() => { const v = document.querySelector("video[data-sleeve]"); return v && v.currentTime > 0.3 && v.videoWidth > 0; }, { timeout: 30000 }).catch(() => {});
  const loop = () => page.$eval("video[data-sleeve]", (e) => ({ t: e.currentTime, w: e.videoWidth, src: e.src, poster: e.poster, muted: e.muted, loop: e.loop, error: e.error?.message })).catch(() => null);
  const v = await loop();
  check("a real song's loop plays over the cover, found by its year", v?.t > 0.3 && v?.w > 0, v);
  check("its poster's size is filled in", v?.poster && !v.poster.includes("size"), v?.poster);
  await wait(5000);
  const on2 = await loop();
  check("the session's refreshes leave the loop playing", on2?.src === v?.src && on2?.t > v?.t, [v?.t, on2?.t]);
  coverSong = await page.evaluate(() => window.player.song.key);
  await page.keyboard.press("Escape");
  await page.waitForSelector("#full", { hidden: true });

  await page.evaluate((id) => window.plugins.setOn(id, false), movingCovers);
  await reopenPlayer("turning Moving Covers off restores the song's cover", false);
  await page.evaluate((id) => window.plugins.setOn(id, true), movingCovers);
  await reopenPlayer("turning Moving Covers back on restarts the loop", true);
  await page.evaluate(() => window.plugins.setAllOff(true));
  await reopenPlayer("turning all plugins off restores the song's cover", false);
  await page.evaluate(() => window.plugins.setAllOff(false));
  await reopenPlayer("turning plugins back on restarts the loop", true);

  const timedOut = await page.evaluate(async (id) => {
    // Expire the next artwork call before the worker can answer, even on a cache hit.
    const timer = window.setTimeout;
    let request;
    try {
      window.setTimeout = (fn, ms, ...args) => ms === 60_000 ? queueMicrotask(fn) : timer(fn, ms, ...args);
      request = window.plugins.sleeve(window.player.song);
    } finally {
      window.setTimeout = timer;
    }
    await request;
    return !window.plugins.runningOf(id) && window.plugins.find(id).on;
  }, movingCovers);
  check("a timeout removes the worker and leaves the plugin on", timedOut);
  await reopenPlayer("a timeout restores the song's cover", false);
  await page.evaluate((id) => window.plugins.setOn(id, false), movingCovers);
  await page.evaluate((id) => window.plugins.setOn(id, true), movingCovers);
  await reopenPlayer("switching off and on after a timeout restarts the loop", true);
}

if (installed.length > 1) {
  await listed();
  await page.waitForSelector("[data-installed]");
  const order = () => page.$$eval("[data-installed]", (rows) => rows.map((r) => r.dataset.installed));
  const before = await order();
  const handles = await page.$$("[data-row] [data-handle]");
  const first = await handles[0].boundingBox();
  const last = await handles.at(-1).boundingBox();
  await page.mouse.move(last.x + last.width / 2, last.y + last.height / 2);
  await page.mouse.down();
  await page.mouse.move(first.x + first.width / 2, first.y + first.height / 2, { steps: 12 });
  await page.mouse.up();
  await page.waitForFunction((id) => document.querySelector("[data-installed]")?.dataset.installed === id, {}, before.at(-1));
  check("dragging the last plugin to the top keeps the others in order", (await order()).join() === [before.at(-1), ...before.slice(0, -1)].join());
}

for (const id of installed.reverse()) {
  await open(id);
  await clickText("[data-plugin-menu]");
  await page.waitForFunction(() => [...document.querySelectorAll("dialog button, [role=menu] button, .popover button")].some((b) => b.textContent.trim() === "Remove"));
  await page.evaluate(() => [...document.querySelectorAll("dialog button, [role=menu] button, .popover button")].find((b) => b.textContent.trim() === "Remove").click());
  await page.waitForSelector("#confirm-yes");
  await clickText("#confirm-yes");
  await page.waitForFunction((x) => !window.plugins.find(x), {}, id);
  await listed();
  await page.waitForFunction((x) => !document.querySelector(`[data-installed="${x}"]`), {}, id);
  if (id === movingCovers) await reopenPlayer("removing Moving Covers restores the song's cover", false);
}
if (installed.length) {
  fetched.length = 0;
  await page.reload({ waitUntil: "load" });
  await start();
  await wait(800);
  check("removed: nothing of the host loads", hostLoaded().length === 0 && !(await page.evaluate(() => localStorage.getItem("nori-plugins"))), hostLoaded());
}

if (index) {
  noProxy = true;
  await page.reload({ waitUntil: "load" });
  await start();
  await hash(get());
  await page.waitForSelector("[data-plugin]", { timeout: 20000 });
  const covers = await page.$eval('[data-plugin="fm.nori.moving-covers"]', (e) => ({ fit: e.dataset.fit, why: e.querySelector(".why")?.textContent, install: !!e.querySelector("[data-install]") }));
  check("no route on the server: a plugin that names hosts is greyed", covers.fit === "Blocked" && !covers.install, covers);
}

await browser.close();
console.log(failures ? `${failures} failed` : "all good");
process.exit(failures ? 1 : 0);
