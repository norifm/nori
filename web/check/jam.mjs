// Two browsers (two headless Chrome profiles, each owning its own databases) over the local Navidrome
// (tools/dev-server.sh) through web/serve.py, meeting on a sync server on this computer (the self-hosted
// one of the neighbouring nori-sync checkout, as tools/sync-check.sh starts it):
//
//   python3 web/serve.py --port 8081 --server http://localhost:4533
//   node web/check/jam.mjs http://localhost:8081/ SYNC_SERVER_ADDRESS [playon,jam]
//
// For the web image with NORI_SYNC=true and the fixture proxied, open the exact invitation in a
// clean browser, without entering a server address or signing the guest in:
//   node web/check/jam.mjs http://localhost:8080/ http://localhost:8080 embedded
//
// Play On: the browsers pair into one group of devices; the first plays and moves the music to the second
// from its devices pane; the second plays it on from there and the first shows it playing there; then it
// is moved back.
// A jam: the host starts one and plays; the guest joins with the invite link and sees the host's song;
// the guest's pick arrives as a request, the host accepts it, and it lands in the host's queue; the
// guest listens along and hears music; the host ends the jam and the guest is back on its own profile. In a
// second one the guest waits to be let in, and the host loads its tab again and hosts on.
import puppeteer from "puppeteer-core";
import { chrome } from "./chrome.mjs";
import { album } from "./fixtures.mjs";
import { signIn } from "./signin.mjs";

const [url, server] = process.argv.slice(2);
if (!url || !server) {
  console.error("usage: node web/check/jam.mjs URL SYNC_SERVER_ADDRESS [playon,jam|embedded]");
  process.exit(2);
}
const only = process.argv[4]?.split(",");
const embedded = process.argv[4] === "embedded";
const browser = await puppeteer.launch({
  executablePath: chrome(),
  headless: "new",
  args: ["--autoplay-policy=no-user-gesture-required", "--mute-audio", "--disable-background-timer-throttling", "--disable-renderer-backgrounding", "--disable-backgrounding-occluded-windows"],
});
const logs = [];
const failures = [];
const report = {};
const expect = (ok, what) => ok || failures.push(what);

/** A page in a fresh browser profile, signed in and on Home; its sound card at `rate` when given. */
async function open(name, rate) {
  const ctx = await browser.createBrowserContext();
  const page = await ctx.newPage();
  if (rate) {
    await page.evaluateOnNewDocument((r) => {
      const Card = window.AudioContext;
      window.AudioContext = class extends Card {
        constructor(o = {}) {
          super({ ...o, sampleRate: r });
        }
      };
    }, rate);
  }
  await page.setViewport({ width: 1280, height: 800 });
  page.on("pageerror", (e) => logs.push(`${name} pageerror: ${e}`));
  page.on("console", (m) => m.type() === "error" && !m.text().includes("404") && logs.push(`${name} console: ${m.text()}`));
  if (embedded && name === "guest") return page;
  await page.goto(url, { waitUntil: "load" });
  await page.waitForFunction(() => window.nori?.coreMs !== undefined, { timeout: 60000 });
  await signIn(page, 60000);
  await page.waitForFunction(() => window.nori.page === "home" && window.nori.playerReadyAt !== undefined, { timeout: 60000 });
  if (embedded) {
    if ((await syncState(page)).server !== server) throw new Error("the web host did not select its own relay");
  } else await page.evaluate((s) => window.ask("sync_server", s), server);
  return page;
}

const ask = (page, call, ...args) => page.evaluate((c, a) => window.ask(c, ...a), call, args);
const json = async (page, call, ...args) => JSON.parse(await ask(page, call, ...args));
const until = (page, f, arg, timeout = 30000) => page.waitForFunction(f, { timeout, polling: 250 }, arg);
const heard = (page) => page.evaluate(async () => (await window.nori.heard?.())?.seconds ?? 0);

const syncState = (page) => json(page, "sync_state", "{}");

/** Pairs browser `a` into browser `b`'s group of devices: `a`, the new device, shows its code; `b` takes it and confirms; `a` joins. */
async function pair(a, b) {
  await ask(a, "sync_code");
  await until(a, async () => !!JSON.parse(await window.ask("sync_state", "{}")).code);
  await ask(b, "sync_take", (await syncState(a)).code);
  await until(b, async () => JSON.parse(await window.ask("sync_state", "{}")).pairing === "Confirm");
  await ask(b, "sync_confirm", true);
  await until(a, async () => JSON.parse(await window.ask("sync_state", "{}")).pairing === "Join");
  await ask(a, "sync_join");
  await until(b, async () => JSON.parse(await window.ask("sync_state", "{}")).paired, null, 60000);
}

/** Opens pane `name` in the side sheet from the player bar. */
async function pane(page, name) {
  const selector = name === "devices" ? "#devices" : `#side #${name}`;
  if (!(await page.$(selector))) await page.click(`#bar [data-pane=${name}]`);
  await page.waitForSelector(selector);
}

const host = await open("host");
// The worker guesses 48 kHz until a page has a sound card: music moved to the guest opens before its card.
let guest = await open("guest", 44100);

async function join(link) {
  await guest.bringToFront();
  if (embedded) {
    if (!link.startsWith(server + "/jam#")) throw new Error("the invite points outside the web host");
    await guest.goto(link, { waitUntil: "load" });
    await guest.waitForFunction(() => window.nori?.page === "home", { timeout: 60000 });
    return;
  }
  await pane(guest, "devices");
  // The pane slides in: a locator waits until the button stands still.
  await guest.locator("#jam-join-open").click();
  await guest.waitForSelector("#jam-link");
  await guest.type("#jam-link", link);
  await guest.keyboard.press("Enter");
}

// Before there is a first song, the phone layout has no player from which to leave the jam.
if (embedded || !only || only.includes("jam")) {
  await pane(host, "devices");
  const fits = () => host.$eval("#devices", (d) => d.scrollWidth === d.clientWidth);
  await host.waitForSelector("#jam-start");
  expect(await fits(), "the start and join rows fit the devices pane");
  const link = await ask(host, "jam_open", false, false, false);
  await host.waitForSelector("#jam-invite");
  expect(await fits(), "the host's admission choices fit the devices pane");
  await host.keyboard.press("Escape");
  await host.waitForSelector("#devices", { hidden: true });
  const phone = { width: 320, height: 685 };
  if (embedded) await guest.setViewport(phone);
  await join(link);
  if (!embedded) {
    await guest.waitForSelector("#side #queue");
    await guest.setViewport(phone);
  }
  await guest.locator(".waiting-jam button").click();
  if (embedded) {
    await guest.waitForSelector("#welcome", { timeout: 60000 });
  } else {
    await until(guest, async () => !JSON.parse(await window.ask("jam"))?.guest && !document.querySelector(".waiting-jam"));
    expect(!(await json(guest, "now")).song, "leaving an empty jam restores the previous empty queue");
  }
  await ask(host, "jam_close");
  await guest.setViewport({ width: 1280, height: 800 });
}

// The host plays an album with a click (the sound card needs it).
const played = await album(host, "Second Wind", "Alpha Waves");
// A click starts the sound only in the tab in front.
await host.bringToFront();
await host.evaluate((id) => (location.hash = `#/album/${id}`), played.id);
await host.waitForSelector(".songs li .play");
await (await host.$$(".songs li .play"))[0].click();
await until(host, async () => ((await window.nori.heard?.())?.seconds ?? 0) > 1).catch(async (e) => {
  console.log("host playback", await host.evaluate(async () => {
    const n = JSON.parse(await window.ask("now"));
    return { heard: await window.nori.heard?.(), state: n.state, positionMs: n.positionMs, song: n.song?.title };
  }), logs.join("\n"));
  throw e;
});

if (!only || only.includes("playon")) {
  await pair(host, guest);
  // A browser opened while another device plays shows that playback, and its Pause reaches it.
  const late = await open("late");
  await pair(late, host);
  await until(late, async () => !!JSON.parse(await window.ask("now"))?.device, null, 30000).catch(() => {});
  const follows = (await json(late, "now")).device;
  await ask(late, "toggle");
  await until(host, async () => JSON.parse(await window.ask("now"))?.state === "Paused", null, 15000).catch(() => {});
  const paused = (await json(host, "now")).state;
  await ask(late, "toggle");
  await until(host, async () => JSON.parse(await window.ask("now"))?.state === "Playing", null, 15000).catch(() => {});
  report.lateBrowser = { follows, hostAfterPause: paused, hostAfterPlay: (await json(host, "now")).state };
  expect(!!follows && paused === "Paused" && report.lateBrowser.hostAfterPlay === "Playing", "a browser opened later shows the playing device and pauses and plays it");
  await late.browserContext().close();
  // The other browser shows in the devices pane once the group has it; a click moves the music there.
  await pane(host, "devices");
  // The other browser by its id (the group also lists the late one, gone).
  const there = (await json(guest, "devices", "{}")).me;
  await host.waitForSelector(`#devices [data-device="${there}"]`, { timeout: 60000 });
  const song = (await json(host, "now")).song.title;
  const guestHeard = await heard(guest);
  const t0 = Date.now();
  await host.click(`#devices [data-device="${there}"]`);
  await until(guest, async () => JSON.parse(await window.ask("now"))?.state === "Playing", null, 30000).catch(() => {});
  await until(guest, async (h) => ((await window.nori.heard?.())?.seconds ?? 0) > h + 2, guestHeard, 30000).catch(() => {});
  const movedMs = Date.now() - t0;
  const onGuest = await json(guest, "now");
  const paceT = Date.now();
  await new Promise((r) => setTimeout(r, 3000));
  const pace = ((await json(guest, "now")).positionMs - onGuest.positionMs) / (Date.now() - paceT);
  await until(host, async () => !!JSON.parse(await window.ask("now"))?.device, null, 15000).catch(() => {});
  const onHost = await json(host, "now");
  // The bar's output button is a glyph: its label names the device.
  const shownThere = await host.$eval("#bar .output", (b) => b.getAttribute("aria-label")).catch(() => "");
  const hostHeard = await heard(host);
  await new Promise((r) => setTimeout(r, 1500));
  const hostQuiet = (await heard(host)) - hostHeard;
  report.playOn = { song, there: onGuest.song?.title, guestState: onGuest.state, guestHeardS: (await heard(guest)) - guestHeard, hostShows: onHost.device, hostHeardWhileThere: hostQuiet, movedMs, pace };
  expect(onGuest.song?.title === song && onGuest.state === "Playing" && !onGuest.device && report.playOn.guestHeardS > 2, "music moved to another browser plays there");
  expect(Math.abs(pace - 1) < 0.04, "music moved to a browser whose sound card is 44.1 kHz plays at its own pace");
  expect(onHost.device && shownThere.includes(onHost.device) && hostQuiet < 0.2, "the browser it moved from shows it playing there and plays nothing");
  // Its page leaves it playing, and controls it again.
  await host.click(`#devices [data-options="${there}"]`);
  await (await host.waitForSelector("#device-disconnect")).click();
  await until(host, async () => !JSON.parse(await window.ask("now"))?.device, null, 15000).catch(() => {});
  const apart = { host: await json(host, "now"), guest: await json(guest, "now") };
  expect(!apart.host.device && apart.host.state !== "Playing" && apart.guest.state === "Playing", "a disconnected browser plays on, and this one has its own player, paused");
  await (await host.waitForSelector(`#devices [data-options="${there}"]`)).click();
  await (await host.waitForSelector("#device-connect")).click();
  await until(host, async () => !!JSON.parse(await window.ask("now"))?.device, null, 15000).catch(() => {});
  const again = { host: await json(host, "now"), guest: await json(guest, "now") };
  expect(!!again.host.device && again.guest.state === "Playing" && again.guest.song?.title === apart.guest.song?.title, "connected again, it is controlled from here and plays on");
  // Back here.
  const back = await heard(host);
  await host.click('#devices [data-device=""]');
  await host.keyboard.press("Escape");
  await host.waitForSelector("#devices", { hidden: true });
  await until(host, async () => { const n = JSON.parse(await window.ask("now")); return n.state === "Playing" && !n.device; }, null, 30000).catch(() => {});
  await until(host, async (h) => ((await window.nori.heard?.())?.seconds ?? 0) > h + 2, back, 30000).catch(() => {});
  const home = await json(host, "now");
  // The other browser shows it playing here, and plays nothing itself.
  await until(guest, async () => !!JSON.parse(await window.ask("now"))?.device, null, 15000).catch(() => {});
  const left = await json(guest, "now");
  const guestBefore = await heard(guest);
  await new Promise((r) => setTimeout(r, 1500));
  report.playOnBack = { song: home.song?.title, state: home.state, device: home.device, heardS: (await heard(host)) - back, guestShows: left.device, guestHeardS: (await heard(guest)) - guestBefore };
  expect(home.song?.title === song && home.state === "Playing" && !home.device && report.playOnBack.heardS > 2, "music moved back plays here again");
  expect(!!left.device && report.playOnBack.guestHeardS < 0.2, "the other browser shows it playing here and plays nothing");
}

if (embedded || !only || only.includes("jam")) {
  const link = await ask(host, "jam_open", false, true, false);
  await until(host, async () => JSON.parse(await window.ask("jam")).hosting);
  report.host = { link: !!link, jam: await json(host, "jam") };
  expect(typeof link === "string" && link.length > 0, "the host's jam has an invite link");

  if (!only || only.includes("playon")) {
    // The browser paired above is another control for the same host. Only an unpaired guest can join.
    await pane(guest, "devices");
    await guest.waitForSelector("#devices #jam-invite");
    const paired = await json(guest, "jam");
    const rows = await guest.$$eval("#devices .jam-row", (rows) => rows.map((row) => row.innerText));
    expect(paired.hosting && paired.device && paired.link === link && rows.length === 1 && rows[0].includes(paired.device), "one Jam row names the paired host and offers its invite");
    await guest.browserContext().close();
    guest = await open("guest", 44100);
  }
  await join(link);
  await until(guest, async () => JSON.parse(await window.ask("jam"))?.guest === true, null, 60000);
  await until(guest, async () => JSON.parse(await window.ask("now"))?.song?.title, null, 60000);
  // Home can mount before the host answers. Its shelves must fill without a second visit.
  await until(guest, () => window.nori?.page === "home" && window.nori.albums > 0 && !!document.querySelector("section[data-row] .shelf-cards"));
  if (embedded) {
    expect(await guest.evaluate(() => location.pathname === "/" && !location.hash.includes("k=") && !JSON.stringify(history.state).includes("k=")), "the guest invitation is removed from browser history");
  }
  const seen = await json(guest, "now");
  const hostNow = await json(host, "now");
  report.guest = { jam: await json(guest, "jam"), song: seen.song?.title, hostSong: hostNow.song?.title, jamFlag: seen.jam };
  expect(seen.jam && seen.song?.title === hostNow.song?.title, "the guest sees the host's song");
  expect(report.guest.jam.homeOnly === null, "a guest's invite is never used as a host address");
  await until(host, async () => JSON.parse(await window.ask("jam")).members.length >= 2);
  report.members = (await json(host, "jam")).members.map((m) => `${m.name}:${m.role}`);

  // Joining from Devices must leave the guest at the queue. Watching is not listening, and only
  // the host or an admin can change what everyone hears.
  await guest.waitForSelector("#side #queue", { visible: true, timeout: 10000 });
  const control = (selector) => guest.$(selector).then(Boolean);
  await guest.waitForSelector('#bar .jam-audio[data-audio="Muted"]', { visible: true });
  expect(!(await control("#bar .controls .glyph:not(.jam-audio), #bar .jam-speaker, #bar .seek input, #bar .vol input, #queue .play")), "a watcher sees no unusable player controls");
  expect((await json(guest, "jam")).listening === "Watching", "the guest starts muted");
  await ask(host, "jam_along", false);
  await until(guest, async () => !JSON.parse(await window.ask("jam")).along);
  await guest.waitForSelector("#bar .jam-audio", { hidden: true });
  await ask(host, "jam_along", true);
  await guest.setViewport({ width: 320, height: 685 });
  await guest.waitForSelector(".mini .jam-audio", { visible: true });
  await guest.setViewport({ width: 1280, height: 800 });
  const guestId = (await json(guest, "jam")).you;
  await ask(host, "jam_promote", guestId, true);
  await guest.waitForSelector("#bar .controls .skip", { visible: true });
  expect(await control("#bar .seek input"), "an admin can seek");
  expect(await control("#bar .jam-speaker") && !await control("#bar .jam-audio"), "an admin has a separate local speaker");
  await ask(host, "jam_promote", guestId, false);
  await guest.waitForSelector("#bar .controls .skip", { hidden: true });

  // The guest picks a song of another album: a request the host accepts, which lands in the host's queue.
  // A guest has no album list of its own; it opens the album the host's server has, through the host.
  const other = await album(host, "Far Side", "Nori E2E Two");
  const pick = await guest.evaluate(async (id) => JSON.parse(await window.ask("read", JSON.stringify({ kind: "album", id }))).songs[0], other.id);
  await ask(guest, "enqueue", JSON.stringify([pick]), true);
  await until(host, async () => JSON.parse(await window.ask("jam")).pending.length > 0);
  // The host is asked over whatever it looks at. Put off there, the request waits in Devices.
  await host.bringToFront();
  await pane(host, "queue");
  await host.waitForSelector("#jam-call", { visible: true });
  const request = (await json(host, "jam")).pending[0];
  report.asked = await host.$eval("#jam-call", (c) => c.innerText);
  expect(report.asked.includes(request.song.title) && report.asked.includes(request.from), `the host is asked for the song (${report.asked})`);
  expect(!(await host.$("#side .jam-row, #side .request")), "the queue says nothing of the jam");
  await host.locator("#jam-call .open").click();
  await host.waitForSelector("#jam-sheet .request", { visible: true });
  await host.keyboard.press("Escape");
  await host.waitForSelector("#jam-sheet", { hidden: true });
  expect(!(await host.$("#jam-call")), "a request put off is not asked about again");
  await pane(host, "devices");
  await host.locator("#devices .request .solid").click();
  await until(host, async (id) => JSON.parse(await window.ask("now")).queue.some((s) => s.id === id), pick.id);
  report.request = { title: request.song.title, from: request.from, accepted: true };

  // The guest listens along: its own player plays the jam's music.
  await guest.bringToFront();
  // The earlier Play On check has already played through this browser's sound card.
  const beforeListen = await heard(guest);
  await guest.locator("#bar .jam-audio").click();
  await until(guest, async () => JSON.parse(await window.ask("jam")).listening === "Playing", null, 30000).catch(() => {});
  await until(guest, async (start) => ((await window.nori.heard?.())?.seconds ?? 0) > start + 2, beforeListen, 30000).catch(() => {});
  const along = await guest.evaluate(() => window.nori.heard?.());
  report.along = { listening: (await json(guest, "jam")).listening, heardS: (along?.seconds ?? 0) - beforeListen, dry: along?.dry ?? null };
  expect(report.along.heardS > 2, "a guest listening along hears the jam");
  await guest.waitForSelector("#bar .vol input", { visible: true });
  expect((await control("#bar .controls .main")) && !(await control("#bar .controls .skip")), "a listener controls their own playback and volume");
  await guest.locator("#bar .jam-audio").click();
  await until(guest, async () => JSON.parse(await window.ask("jam")).listening === "Watching");
  await guest.waitForSelector("#bar .vol input", { hidden: true });
  await guest.waitForSelector('#bar .jam-audio[data-audio="Paused"]');
  expect((await json(host, "now")).state === "Playing", "a local pause leaves the host playing");
  await ask(host, "pause");
  await until(host, async () => JSON.parse(await window.ask("now")).state === "Paused");
  // The host pauses locally before its new state reaches the guest.
  await until(guest, async () => JSON.parse(await window.ask("now")).state === "Paused");
  await guest.locator('#bar .jam-audio[data-audio="Paused"]:enabled').click();
  await guest.waitForSelector('#bar .jam-audio[data-audio="HostPaused"]:disabled');
  await ask(host, "play_on");
  await guest.waitForSelector("#bar .vol input", { visible: true });
  await ask(guest, "volume", 0.03);
  await guest.$eval("#bar .vol", (v) => v.dispatchEvent(new WheelEvent("wheel", { deltaY: 100 })));
  await until(guest, () => window.nori.jam.listening === "Watching");
  expect(Math.abs((await json(guest, "now")).volume - 0.03) < 0.001, "wheeling to mute stops the stream and keeps the last audible level");
  expect((await json(host, "now")).state === "Playing", "muting the guest leaves the host playing");

  // The host ends the jam; the guest leaves its guest profile.
  await ask(host, "jam_close");
  if (embedded) {
    // With no previous profile, leaving reloads the app without starting a player.
    await guest.waitForSelector("#welcome", { timeout: 60000 });

    // A link on this host cannot silently direct a guest to a different relay.
    const tampered = new URL(link);
    const params = new URLSearchParams(tampered.hash.slice(1));
    params.set("s", "https://other.invalid");
    tampered.hash = params.toString();
    await guest.goto(tampered.href);
    await guest.waitForSelector(".gate [role=alert]");
    expect(!new URL(guest.url()).hash, "a rejected invitation leaves no key in the address");
    await guest.click(".gate a");
    await guest.waitForSelector("#welcome");
  } else {
    await until(guest, async () => JSON.parse(await window.ask("jam"))?.guest !== true, null, 60000);
    expect(!(await json(guest, "jam"))?.guest, "the guest leaves when the host ends the jam");
  }
  report.ended = { guestProfile: (await json(guest, "profiles")).list.find((p) => p.on) ?? null };

  // Under Ask me first the guest waits outside, with nothing made up about who is in there, and its Home fills
  // by itself once the host lets it in.
  if (!embedded) {
    await pane(host, "queue");
    const asking = await ask(host, "jam_open", true, true, false);
    await join(asking);
    await guest.waitForSelector("#side #queue");
    await pane(guest, "devices");
    await until(guest, () => document.querySelector("#jam-note") && document.querySelector(".library-wait"), null, 60000);
    const outside = await guest.evaluate(() => ({ page: document.querySelector(".library-wait").innerText.trim(), jam: document.querySelector("#jam-host").innerText, shelves: document.querySelectorAll("section[data-row]").length }));
    report.outside = outside;
    expect(outside.page === "Waiting for the host to let you in" && !outside.shelves, "a guest outside sees that it waits, and no empty shelves");
    expect(!/No one yet|joined/.test(outside.jam), "a guest outside does not know who is in the jam");
    await until(host, async () => JSON.parse(await window.ask("jam")).knocking.length === 1);
    // The host is told wherever it is in the app, and lets the guest in from there.
    const knock = await host.waitForFunction(() => document.querySelector("#jam-call")?.innerText.trim(), { timeout: 15000 }).then((t) => t.jsonValue(), () => null);
    expect(/ wants to join/.test(knock ?? ""), `the host is told who knocks (${knock})`);
    await host.locator("#jam-call .solid").click();
    await until(guest, () => !document.querySelector(".library-wait") && !!document.querySelector("section[data-row] .shelf-cards"), null, 30000).catch(() => {});
    expect(await guest.evaluate(() => !document.querySelector(".library-wait") && !!document.querySelector("section[data-row] .shelf-cards")), "the guest's Home fills once the host lets it in");

    // The host loads its tab again: the same jam goes on, with the same guest and without asking for it anew.
    const roomed = async () => (await json(host, "jam")).members.map((m) => m.name);
    const before = await roomed();
    await host.reload({ waitUntil: "load" });
    await host.waitForFunction(() => window.nori?.playerReadyAt !== undefined, { timeout: 60000 });
    await until(host, async () => JSON.parse(await window.ask("jam"))?.hosting && JSON.parse(await window.ask("jam")).members.length === 2).catch(() => {});
    const back = await json(host, "jam");
    report.back = { hosting: back?.hosting, sameLink: back?.link === asking, members: back?.members.length, knocking: back?.knocking.length };
    expect(back?.hosting && back.link === asking && !back.knocking.length, "a host that loads its tab again is back in its jam");
    expect(back && (await roomed()).join() === before.join(), "the guest it had let in is still in");
    await until(guest, async () => JSON.parse(await window.ask("jam")).note?.kind !== "HostGone").catch(() => {});
    expect((await json(guest, "jam")).note?.kind !== "HostGone", "the guest has its host again");

    // Its tab goes to another page: the browser keeps nori frozen for Back, where it answers nobody.
    const note = async () => (await json(guest, "jam")).note?.kind;
    await host.evaluate(() => (window.left = true));
    await host.goto("about:blank");
    await until(guest, async () => JSON.parse(await window.ask("jam")).note?.kind === "HostGone", null, 15000).catch(() => {});
    expect((await note()) === "HostGone", "the guest hears that its host went to another page");
    await host.goBack();
    await host.waitForFunction(() => !window.left && window.nori?.playerReadyAt !== undefined, { timeout: 60000 });
    await until(guest, async () => JSON.parse(await window.ask("jam")).note?.kind !== "HostGone").catch(() => {});
    expect((await json(host, "jam"))?.link === asking && (await note()) !== "HostGone", "and has it again after Back");
    await ask(host, "jam_close");
    await until(guest, async () => JSON.parse(await window.ask("jam"))?.guest !== true, null, 60000);
  }
}

// Nothing left playing.
for (const page of embedded ? [host] : [host, guest]) {
  if ((await json(page, "now")).state === "Playing") await ask(page, "pause");
  await until(page, async () => JSON.parse(await window.ask("now")).state !== "Playing", null, 15000);
}

report.failures = failures;
console.log(JSON.stringify(report, (key, value) => key === "link" || key === "homeOnly" ? !!value : value, 1));
if (logs.length) console.log(logs.slice(0, 30).join("\n"));
await browser.close();
process.exit(failures.length ? 1 : 0);
