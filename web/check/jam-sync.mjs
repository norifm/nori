// A jam between browsers as its guest hears it, measured from what their sound cards play (tap.mjs): AutoMix on,
// songs with a beat (tools/dev-server.sh makes them with beats.mjs), over web/serve.py and a sync server on this
// computer.
//
//   python3 web/serve.py --port 8081 --server http://localhost:4533 --sync SYNC_SERVER [--kbps N] [--delay MS] [--octo]
//   node web/check/jam-sync.mjs mix|move http://localhost:8081/ [--automix DJ] [--start-within S] [--trace FILE]
//
// The guest is a new browser that opens the invite, with no account: signed in to the host's server it would stream
// with that account and never touch the jam's share. It joins in the middle of a song and starts to listen. mix: the
// host's song mixes into the next one, the host seeks, and skips to another song. move: the jam and its music go to the
// host's other browser, and back. Through all of it the guest plays, in step with the host. DJ mixes are the longest
// ones, so a guest is likelier to join near one. A slow server (--kbps) needs a longer --start-within than the 2.5 s
// asked for.
import fs from "node:fs";
import puppeteer from "puppeteer-core";
import { parseArgs } from "node:util";
import { chrome } from "./chrome.mjs";
import { album } from "./fixtures.mjs";
import { signIn } from "./signin.mjs";
import { beside, loud, recording, tap } from "./tap.mjs";

const { values, positionals } = parseArgs({ allowPositionals: true, options: { automix: { type: "string", default: "SMOOTH" }, "start-within": { type: "string", default: "2.5" }, trace: { type: "string" } } });
const [scene, url] = positionals;
if (!["mix", "move"].includes(scene) || !url) {
  console.error("usage: node web/check/jam-sync.mjs mix|move URL [--automix SMOOTH|DJ] [--start-within S] [--trace FILE]");
  process.exit(2);
}
const args = ["--autoplay-policy=no-user-gesture-required", "--disable-background-timer-throttling", "--disable-renderer-backgrounding", "--disable-backgrounding-occluded-windows"];
const failures = [];
const report = {};
const logs = [];
const expect = (ok, what) => ok || failures.push(what);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const wall = () => performance.timeOrigin + performance.now();
/** Where the check is, for one that does not end. */
const step = (what) => console.error(((wall() - began) / 1000).toFixed(1), what);

const began = wall();
// A browser each, as two people have: one busy page never holds the other up.
async function open(name) {
  const browser = await puppeteer.launch({ executablePath: chrome(), headless: "new", args, ignoreDefaultArgs: ["--mute-audio"] });
  const page = (await browser.pages())[0];
  page.on("pageerror", (e) => logs.push(`${name} pageerror: ${e}`));
  page.on("console", (m) => logs.push(`${((wall() - began) / 1000).toFixed(2)} ${name}: ${m.text()}`));
  await tap(page);
  await page.setViewport({ width: 1280, height: 800 });
  if (name === "guest") return page;
  await page.goto(url, { waitUntil: "load" });
  await page.waitForFunction(() => window.nori?.coreMs !== undefined, { timeout: 60000 });
  await signIn(page, 60000);
  await page.waitForFunction(() => window.nori.page === "home" && window.nori.playerReadyAt !== undefined, { timeout: 60000 });
  return page;
}

const ask = (page, call, ...a) => page.evaluate((c, x) => window.ask(c, ...x), call, a);
const json = async (page, call, ...a) => JSON.parse(await ask(page, call, ...a));
const until = (page, f, arg, timeout = 30000) => page.waitForFunction(f, { timeout, polling: 50 }, arg);

const [host, guest, desk] = await Promise.all([open("host"), open("guest"), scene === "move" && open("desk")]);
step("signed in");
if (desk) {
  // The host's other browser, a device of the same person's.
  const state = (page, want) => until(page, async (w) => JSON.parse(await window.ask("sync_state", "{}"))[w[0]] === w[1], want);
  await ask(desk, "sync_code");
  await until(desk, async () => !!JSON.parse(await window.ask("sync_state", "{}")).code);
  await ask(host, "sync_take", (await json(desk, "sync_state", "{}")).code);
  await state(host, ["pairing", "Confirm"]);
  await ask(host, "sync_confirm", true);
  await state(desk, ["pairing", "Join"]);
  await ask(desk, "sync_join");
  await state(host, ["paired", true]);
  step("paired");
}
await ask(host, "setting", "crossfadeSec", "0");
await ask(host, "setting", "autoMix", values.automix);
const songs = [];
for (const n of [1, 2, 3, 4]) {
  const { id } = await album(host, `Floor ${n}`, "Nori Beats");
  songs.push(...(await json(host, "read", JSON.stringify({ kind: "album", id }))).songs);
}
// A click starts the sound card.
await host.evaluate((id) => (location.hash = `#/album/${id}`), songs[0].albumId);
await host.locator(".songs li .play").click();
await until(host, async () => JSON.parse(await window.ask("now")).positionMs > 500);
await ask(host, "play", JSON.stringify(songs), 0, false, "", "");
await until(host, async () => { const n = JSON.parse(await window.ask("now")); return n.queue?.length === 4 || n.index === 0 && n.positionMs > 300 && n.state === "Playing"; });
step("the host plays");
if (scene === "mix") {
  // The plan can arrive late. Check for the mix itself once the guest joins.
  await until(host, async () => { const t = JSON.parse(await window.ask("now"))?.transition; return t && !["Gapless", "EqualPowerFade"].includes(t.kind); }).catch(() => {});
  report.plan = (await json(host, "now")).transition;
  step(report.plan ? "planned" : "waiting for a plan");
}
await ask(host, "seek", scene === "mix" ? 60000 : 20000);
await sleep(1500);

const link = await ask(host, "jam_open", false, true, false);
step("invited");
const t0 = wall();
if (new URL(link).origin !== new URL(url).origin) throw new Error(`the page is not on its own sync server (web/serve.py --sync): ${new URL(link).origin}`);
await guest.goto(link, { waitUntil: "load" });
await until(guest, () => window.nori?.page === "home");
await until(guest, async () => JSON.parse(await window.ask("jam"))?.guest === true && !!JSON.parse(await window.ask("now"))?.song);
await guest.waitForSelector("#bar .jam-audio", { visible: true });
report.joinedMs = Math.round(wall() - t0);

// What each side says of itself, and what the pages tell their people, all along.
const seen = [];
const toasts = new Set();
let watching = true;
const watch = (async () => {
  while (watching) {
    const read = async (page) => page.evaluate(async () => {
      const [n, j] = [JSON.parse(await window.ask("now")), JSON.parse(await window.ask("jam"))];
      return { at: performance.timeOrigin + performance.now(), song: n?.song?.title, index: n?.index, state: n?.state, ms: n?.positionMs, mixing: n?.mixing, buffering: n?.buffering, listening: j?.listening, note: j?.note?.kind, why: j?.note?.why, toast: document.querySelector(".toast")?.innerText?.trim() };
    });
    const [h, g] = await Promise.all([read(host), read(guest)]);
    seen.push({ h, g });
    for (const [who, s] of [["host", h], ["guest", g]]) {
      if (s.toast) toasts.add(`${who}: ${s.toast}`);
      if (s.note) toasts.add(`${who} note: ${s.note} ${s.why ?? ""}`);
    }
    await sleep(200);
  }
})();

step("joined");
const pressed = wall();
await guest.locator("#bar .jam-audio").click();
await until(guest, async () => window.heardCard.chunks.some((c) => c.x.some((v) => Math.abs(v) > 0.01)), undefined, 15000).catch(() => {});
step("heard");

/** What happened, and when: each part lasts until the next. The guest is in step from `settleS` on, and stops `stops`
 * times at most: as the host does. */
const parts = [];
const part = (name, settleS = 0, stops = 0) => (step(name), parts.push({ name, at: wall(), settleS, stops }));
part("before", 4);
if (scene === "mix") {
  // The host's own change of song.
  const started = await until(host, async () => JSON.parse(await window.ask("now")).mixing).then(() => true, () => false);
  expect(started, "the host started mixing");
  part("mix");
  const finished = await until(host, async () => { const n = JSON.parse(await window.ask("now")); return n.index === 1 && !n.mixing; }, undefined, 25000).then(() => true, () => false);
  expect(finished, "the second song played on after the mix");
  part("after");
  await sleep(6000);
  await ask(host, "seek", 50000);
  part("sought", 1, 1);
  await sleep(6000);
  // To a song the host has not shared yet.
  await ask(host, "jump", 3);
  part("skipped", 1.5, 1);
  await sleep(8000);
} else {
  await sleep(6000);
  const there = (await json(desk, "devices", "{}")).me;
  const plays = (page) => until(page, async () => { const n = JSON.parse(await window.ask("now")); return n?.state === "Playing" && !n.device; }).then(() => true, () => false);
  part("moved", 2);
  await ask(host, "pick", there);
  expect(await plays(desk), "the jam moved to the other browser");
  await sleep(9000);
  part("back", 2);
  await ask(host, "pick", "");
  expect(await plays(host), "the jam moved back");
  await sleep(9000);
}
const ended = wall();
watching = false;
await watch;
const pages = [host, guest, ...(desk ? [desk] : [])];

const [h, g, d] = await Promise.all(pages.map(recording));
const lines = [];
// Short enough that a correction gliding a few ms a second still sounds alike.
const HEARD_MS = 250;
for (let t = pressed; t < ended - 1500; t += 250) {
  // Compare with the intended device. Picking the louder one would accept a failed transfer.
  const moved = parts.findLast((p) => p.at <= t)?.name === "moved";
  const m = beside(moved ? d : h, g, t, HEARD_MS);
  lines.push({ at: t, s: (t - pressed) / 1000, ...m, along: m.like > 0.5 });
}
// Its first music is known as the page writes it, a little before it is heard.
while (parts[0].at < ended && loud(g, parts[0].at, 10) < 1e-3) parts[0].at += 10;
/** The guest's silences of `ms` or more in a part, ms long each. */
const gaps = (from, to, ms = 60) => {
  const [found, each] = [[], 10];
  let quiet = 0;
  for (let t = from; t < to; t += each) {
    if (loud(g, t, each) < 1e-3) quiet += each;
    else {
      if (quiet >= ms) found.push({ atS: (t - quiet - from) / 1000, ms: quiet });
      quiet = 0;
    }
  }
  return found;
};
const near = (l) => l?.along && Math.abs(l.lateMs) < 10;
const inStep = (from) => {
  const i = lines.findIndex((l, i) => l.at >= from && lines.slice(i, i + 5).every(near) && i + 5 <= lines.length);
  return i < 0 ? null : (lines[i].at - from) / 1000;
};
report.pressToSoundS = inStep(pressed);
parts.forEach(({ name, at, settleS }, i) => {
  const to = parts[i + 1]?.at ?? ended;
  const whole = lines.filter((l) => l.at >= at + settleS * 1000 && l.at + HEARD_MS <= to);
  // Music heard across a slip is like neither side of it, or like the beat beside it: it counts only when that lasts.
  const apart = whole.some((_, i) => i + 5 <= whole.length && !whole.slice(i, i + 5).some(near));
  const late = whole.map((l) => (l.along ? Math.abs(l.lateMs) : 0));
  const worstMs = Math.max(0, ...late.slice(1).map((ms, i) => Math.min(ms, late[i])));
  const inOrder = late.filter((_, i) => whole[i].along).sort((x, y) => x - y);
  report[name] = { lastsS: (to - at) / 1000, inStepAfterS: inStep(at), windows: whole.length, along: inOrder.length, apart, medianMs: inOrder[inOrder.length >> 1], worstMs, silences: gaps(at, to - 1000) };
});
report.told = [...toasts];

expect(report.pressToSoundS !== null && report.pressToSoundS <= Number(values["start-within"]), "a guest hears the jam, in step, soon after it asks to");
for (const { name, stops } of parts) {
  const r = report[name];
  expect(r.along > 0 && !r.apart, `${name}: the guest plays what the host plays`);
  expect(r.worstMs <= 10, `${name}: the guest is in step`);
  expect(r.silences.length <= stops, `${name}: the guest's music stops only as the host's does`);
}
expect(!report.told.some((t) => /read this track|answer/i.test(t) || t.includes("Unreachable")), "nobody is told of a song that could not be read");

report.failures = failures;
console.log(JSON.stringify(report, null, 1));
if (values.trace) fs.writeFileSync(values.trace, JSON.stringify({ report, pressed, parts, lines, seen, logs, clocks: [h, g, d].filter(Boolean).map((r) => ({ ahead: r.ahead, clock: r.clock, shifted: r.shifted })) }));
await Promise.all(pages.map((p) => p.browser().close()));
process.exit(failures.length ? 1 : 0);
