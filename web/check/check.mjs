// The web client in headless Chrome against the local Navidrome (tools/dev-server.sh) through
// web/serve.py: sign-in, browsing, an album's dyed paper, the songs' orders, the genres and a long playlist's filter, the listening
// stats, search, a profile's icon picked, a song streamed and played, next and previous, a seek to just before the queue's end played out, a song taken out
// of the queue, a right click's menu on each kind of item, Back one step out of Now Playing, synced lyrics,
// a crossfade and an AutoMix transition heard as continuous samples, the seek bar running and holding, a
// click on a lyric line, how soon a pause is heard, a page reopened where it left, a group member's playlist
// and album opened over another member's of the same id, a seal moved elsewhere followed on the page without
// reading it again, About and its licenses. Exits non-zero when
// something is off, and prints what it saw.
//
//   npm --prefix web/check install && node web/check/check.mjs [http://localhost:8080/] [phase]
//   SLOW_URL=http://localhost:8081/ node web/check/check.mjs ...   (also a Play during a slow load)
//   THROTTLED_URL=http://localhost:8082/ node web/check/check.mjs ...   (also a song started at 400 kbit/s)
//
// The albums it plays are tools/dev-server.sh's (fixtures.mjs). CHROME names the browser (chrome.mjs).
// Headless Chrome is muted: what the AudioWorklet played is checked instead (frames, running dry,
// silences over 20 ms).
import fs from "node:fs";
import { fileURLToPath } from "node:url";
import zlib from "node:zlib";
import puppeteer from "puppeteer-core";
import { chrome } from "./chrome.mjs";
import { albumList, fixture, callWorker } from "./fixtures.mjs";
import { signIn } from "./signin.mjs";

const url = process.argv[2] ?? "http://localhost:8080/";
// Phases by name, comma separated; all without.
const only = process.argv[3]?.split(",");
// Play, pause, seeks and skips fade over this while playing (`PLAY_PAUSE_FADE_MS`, `switch_dip`).
const FADE_MS = 150;
// A second address of the client through a throttled server (`web/serve.py --port 8081 --kbps 4000
// --files-kbps 4000`).
const slow = process.env.SLOW_URL;
const browser = await puppeteer.launch({
  executablePath: chrome(),
  headless: "new",
  args: ["--autoplay-policy=no-user-gesture-required", "--mute-audio"],
});
const page = await browser.newPage();
await page.setViewport({ width: 1280, height: 800 });
const logs = [];
page.on("pageerror", (e) => logs.push(`pageerror: ${e}`));
page.on("console", (m) => m.type() === "error" && !m.text().includes("404") && logs.push(`console: ${m.text()}`));
page.on("workercreated", (w) => w.on("console", (m) => m.type() !== "log" && logs.push(`worker ${m.type()}: ${m.text()}`)));
// What the page keeps, and what the sound card heard (null before there is one).
const facts = () => page.evaluate(async () => ({ ...JSON.parse(JSON.stringify(window.nori)), heard: (await window.nori.heard?.()) ?? null }));
const ask = callWorker.bind(null, page);
const now = () => page.evaluate(() => window.now());
const read = (q) => page.evaluate((query) => window.read(query), q);
/** The offline index fills after a sign-in: its artists come last. */
const indexed = () => page.waitForFunction(async () => (await window.read({ kind: "genre", name: "Test" })).summary?.artists > 0, { timeout: 60000, polling: 500 }).catch(() => {});
const report = {};
const failures = [];
const expect = (ok, what) => ok || failures.push(what);

/** Until `p` (this page by default) has heard `s` more seconds than `from` (a `nori.heard`), 60 s at
 * most; the time is the music's, not the clock's. */
const heardFor = (s, from, p = page) => p.waitForFunction(async (x, f) => ((await window.nori.heard?.())?.seconds ?? 0) >= f + x, { timeout: 60000, polling: 100 }, s, from?.seconds ?? 0);
/** Until the queue's index is `i`, 10 s at most. */
const atIndex = (i) => page.waitForFunction(async (x) => (await window.now())?.index === x, { timeout: 10000, polling: 100 }, i).catch(() => {});

/** Opens `h` and waits for its page (`top`) to be drawn. */
async function hash(h, top) {
  await page.evaluate((x) => {
    window.nori.page = undefined;
    // The same address again draws the page again.
    if (location.hash === x) window.dispatchEvent(new HashChangeEvent("hashchange"));
    else location.hash = x;
  }, h);
  await page.waitForFunction((t) => window.nori.page === t, { timeout: 30000 }, top);
}

/** Picks `label` in the menu open: a song's sheet, or a menu dropped from a button; a line, or a bare glyph
 * (the seal) by its label. */
async function pickInMenu(label) {
  await page.waitForSelector("dialog.menu .menu-item, .popover .popover-item");
  for (const b of await page.$$("dialog.menu .menu-item, .popover .popover-item, dialog.menu .glyph, .popover .glyph")) if ((await b.evaluate((x) => x.getAttribute("aria-label") ?? x.textContent)) === label) return b.click();
  throw new Error(`no menu item ${label}`);
}

/** Watches the page's calls to its workers, which all go through Worker.postMessage: each is kept in
 * `window.sent` (`{ call, args }`), and while `window.holding` names a source, a page's read naming it
 * (`read`, a playlist's `read_showing`) waits in `window.held`. Returns what puts the calls back as they were. */
async function watchCalls() {
  await page.evaluate(() => {
    const post = Worker.prototype.postMessage;
    Object.assign(window, { sent: [], held: [], holding: null, unwatch: () => (Worker.prototype.postMessage = post) });
    Worker.prototype.postMessage = function (m, ...rest) {
      const send = () => post.call(this, m, ...rest);
      if (m?.call) window.sent.push({ call: m.call, args: m.args });
      if (window.holding && (m?.call === "read" || m?.call === "read_showing") && window.unpack(m.args[0]).source === window.holding) window.held.push(send);
      else send();
    };
  });
  return () => page.evaluate(() => window.unwatch());
}

/** Aborts the player worker's module as a panic does; until another worker is up over the saved session. */
async function crashPlayer() {
  const crashes = (await facts()).crashes ?? 0;
  await page.evaluate(() => delete window.nori.restartedAt);
  let w;
  for (const x of page.workers()) if (await x.evaluate(() => self.name === "player")) w = x;
  await w.evaluate(() => setTimeout(() => {
    throw new WebAssembly.RuntimeError("unreachable");
  }, 0));
  await page.waitForFunction((n) => window.nori.crashes === n + 1 && window.nori.restartedAt, { timeout: 30000 }, crashes);
}

/** Calls Subsonic endpoint `name` on song `id` as the local server's admin, past this page: a change made
 * elsewhere. */
const subsonic = (name, id) => fetch(new URL(`rest/${name}.view?u=admin&p=admin&v=1.16.1&c=check&f=json&id=${encodeURIComponent(id)}`, url));

// The saved profiles, on Settings › Servers.
const profiles = () => ask("profiles");
const openProfile = async () => (await profiles()).list.find((p) => p.on);
const profileRow = (id) => `#profiles [data-profile="${id}"]`;
/** The server again at another address: a profile of its own. */
const secondAddress = `${new URL(url).origin}/.`;

/** Until `n` profiles are listed, `on` the one open, then drawn on Settings › Servers (a profile opened starts
 * over at its Home); the page the app was on once they were listed. */
async function profilesListed(n, on) {
  await page.waitForFunction(
    async (n_, on_) => {
      const p = window.unpack(await window.ask("profiles"));
      return p.list.length === n_ && p.list.find((x) => x.on)?.id === on_;
    },
    { timeout: 30000, polling: 200 },
    n,
    on,
  );
  // Settled: on its Home, or still on Settings with the rows drawn anew.
  const visible = (await profiles()).list.filter((p) => !p.group).map((p) => p.id);
  await page.waitForFunction(() => window.nori.page === "home" || document.querySelector("#profiles"), { timeout: 30000 });
  const landed = await page.evaluate(() => window.nori.page);
  if (landed !== "settings") await hash("#/settings/Servers", "settings");
  await page.waitForFunction((ids) => JSON.stringify([...document.querySelectorAll("#profiles [data-profile]")].map((r) => r.dataset.profile)) === JSON.stringify(ids), { timeout: 30000 }, visible);
  return landed;
}

/** Opens profile `to` from the top bar's profile menu, which starts over at its Home, then the page shown
 * before again. */
async function switchTo(to) {
  const choices = (await profiles()).list.filter((p) => p.listed && !p.unavailable);
  const at = choices.findIndex((p) => p.id === to);
  if (at < 0) throw new Error("The requested library is missing from the picker");
  if (choices[at].on) return;
  const [was, top] = await page.evaluate(() => [location.hash, window.nori.page]);
  await page.click("#profile-mark");
  await page.waitForSelector(".popover .popover-item.profile");
  await (await page.$$(".popover .popover-item.profile"))[at].click();
  await page.waitForFunction(async (id) => (await window.ask("open_profile")) === id && window.nori.page === "home", { timeout: 30000, polling: 200 }, to);
  await hash(was, top);
}

/** Removing a profile always asks for confirmation. */
async function removeProfile(id) {
  await page.click(`${profileRow(id)} .glyph`);
  await pickInMenu("Remove");
  await page.waitForSelector("#confirm-yes");
  await page.click("#confirm-yes");
}

/** Adds the server at `secondAddress`, which opens; that profile. */
async function addProfile() {
  const was = await profiles();
  await page.click("#add-profile-row");
  await page.click("#add-profile [data-kind=subsonic]");
  await page.type("#add-profile [data-field=url]", secondAddress);
  await page.type("#add-profile [data-field=user]", "admin");
  await page.type("#add-profile [data-field=password]", "admin");
  await page.click("#add-profile-add");
  await page.waitForFunction(async (f) => window.unpack(await window.ask("profiles")).list.some((x) => x.on && x.id !== f), { timeout: 30000, polling: 200 }, was.list.find((p) => p.on).id);
  const added = await openProfile();
  await profilesListed(was.list.length + 1, added.id);
  return added;
}

/** A press on `from` held and moved to `to` (a selector, or a point), let go there. */
async function drag(from, to) {
  const a = await (await page.$(from)).boundingBox();
  await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2);
  await page.mouse.down();
  await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2 + 12, { steps: 3 });
  const b = typeof to === "string" ? await (await page.$(to)).boundingBox() : null;
  const at = b ? { x: b.x + b.width / 2, y: b.y + b.height / 2 } : to;
  await page.mouse.move(at.x, at.y, { steps: 10 });
  await page.mouse.up();
}

/** Members in saved order, regardless of which role they have. */
const membersOf = (id) => profiles().then((p) => p.list.filter((r) => r.group === id).map((r) => r.id).join());

/** Until the members of group `id` are `ids`; then they are. */
async function membersAre(id, ids) {
  await page.waitForFunction(async (g, want) => window.unpack(await window.ask("profiles")).list.filter((r) => r.group === g).map((r) => r.id).join() === want, { timeout: 10000, polling: 200 }, id, ids.join()).catch(() => {});
  return membersOf(id);
}

/** Makes group `name`, an empty folder, drags profiles `ids` onto its row in that order and opens it from
 * the picker: the group, its members and its name. */
async function makeGroup(name, ids) {
  await page.click("#add-profile-row");
  await page.click('dialog [data-kind="group"]');
  await page.waitForSelector('dialog input[data-field="group-name"]');
  await page.type('dialog input[data-field="group-name"]', name);
  await page.keyboard.press("Enter");
  const made = await (await page.waitForFunction(async (n) => window.unpack(await window.ask("profiles")).list.find((p) => p.kind === "group" && p.label === n), { timeout: 10000, polling: 200 }, name)).jsonValue();
  for (const [n, id] of ids.entries()) {
    await page.waitForSelector(profileRow(id));
    await page.waitForSelector(profileRow(made.id));
    await drag(`${profileRow(id)} .opens`, `${profileRow(made.id)} .opens`);
    await membersAre(made.id, ids.slice(0, n + 1));
    await page.waitForSelector(profileRow(id), { hidden: true });
  }
  const members = (await membersOf(made.id)).split(",");
  const { list } = await profiles();
  const group = list.find((p) => p.id === made.id);
  await switchTo(group.id);
  await profilesListed(list.length, group.id);
  return { group, members, named: group.label };
}

await page.goto(url, { waitUntil: "load" });
await page.waitForFunction(() => window.nori?.coreMs !== undefined, { timeout: 30000 });
// Hold the player's startup scan until the page has drawn what Home left in the index.
const checkIndex = !only || only.includes("index");
if (checkIndex) await page.evaluate(() => {
  const post = Worker.prototype.postMessage;
  Worker.prototype.postMessage = function (m, ...rest) {
    if (m?.call !== "sync_index") return post.call(this, m, ...rest);
    Worker.prototype.postMessage = post;
    window.fillIndex = () => new Promise((resolve) => {
      const finished = ({ data }) => {
        if (data.id !== m.id) return;
        this.removeEventListener("message", finished);
        resolve(data.value);
      };
      this.addEventListener("message", finished);
      post.call(this, m, ...rest);
    });
  };
});
await signIn(page);
// A server just started answers its first shelf a moment later.
await page.waitForFunction(() => window.nori.albums > 0, { timeout: 10000 }).catch(() => {});
const start = await facts();
report.start = { coreMs: start.coreMs, loginMs: start.loginMs, homeAlbums: start.albums };
expect(start.albums > 0, "the home page shows albums");

if (checkIndex) {
  await page.waitForFunction(() => !!window.fillIndex, { timeout: 60000 });
  await hash("#/genre/Test", "genre");
  const { summary: partial } = await read({ kind: "genre", name: "Test" });
  if (partial.albums || partial.artists) await page.waitForSelector(".views button.on", { timeout: 10000 });
  const counts = () => page.$$eval(".views button", (tabs) => Object.fromEntries(tabs.map((b) => [b.dataset.view, Number(b.querySelector("small").textContent)])));
  const before = await counts();
  const selected = await page.$(".views button.on");
  const filled = await page.evaluate(() => window.fillIndex());
  const { summary } = await read({ kind: "genre", name: "Test" });
  const caughtUp = await page.waitForFunction((wanted) => ["albums", "artists", "songs"].every((key) =>
    Number(document.querySelector(`.views [data-view="${key}"] small`)?.textContent) === wanted[key]), { timeout: 10000 }, summary).then(() => true, () => false);
  report.index = { before, after: await counts(), summary };
  expect(filled && caughtUp && (partial.artists !== summary.artists || partial.songs !== summary.songs), "the open genre follows the first index without another visit");
  if (selected) expect(await selected.evaluate((b) => b.isConnected && b.classList.contains("on")), "the selected list stays mounted while counts change");
  await hash("#/home", "home");
}

const albums = await albumList(page);
const album = (name, artist) => fixture(albums, name, artist).id;

if (!only || only.includes("browse")) {
  const counts = {};
  const firstArtist = (await read({ kind: "artists" })).artists[0]?.id;
  for (const [h, top, sel] of [["#/library", "all", "section.shelf :is(.card, .genre, .song-shelf .title)"], ["#/albums/alphabeticalByName", "albums", ".grid .card"], ["#/artists", "artists", ".names .name, .grid .card"], ["#/genres", "genres", ".lines li"], ["#/songs", "songs", ".songs li"], [`#/artist/${firstArtist}`, "artist", ".card, .songs li"], ["#/settings", "settings", "[data-page]"], ["#/settings/Playing", "settings", "[data-setting]"]]) {
    await hash(h, top);
    counts[h] = await page.$$eval(sel, (e) => e.length);
    expect(counts[h] > 0 && !(await facts()).pageError, `${h} lists something`);
  }
  const settingsBox = () => page.$eval(".framed .column", (col) => col.getBoundingClientRect().toJSON());
  const beside = await settingsBox();
  const categories = await page.$$eval(".framed .rail a", (links) => links.map((a) => a.dataset.page));
  await pane("queue");
  const below = await settingsBox();
  const fit = await page.$$eval(".framed .tabs a", (links, names) => links.length > 0 && links.length === names.length && links.every((link, i) => {
    const box = link.getBoundingClientRect();
    return link.dataset.page === names[i] && link.checkVisibility({ visibilityProperty: true }) && box.width > 0 && box.left >= 0 && box.right <= document.querySelector("main").getBoundingClientRect().right;
  }), categories);
  expect(below.left < beside.left && below.top > beside.top && fit, "opening the sidebar moves Settings below all its categories");
  await noPane();
  await page.waitForFunction((x) => document.querySelector(".framed .column").getBoundingClientRect().left === x, {}, beside.left);
  // The empty preview offers the same browse page as Enter without navigating on focus.
  const field = "#nav [role=combobox]";
  await page.focus(field);
  await page.waitForSelector("#search-browse", { visible: true });
  expect((await facts()).page === "settings", "empty search keeps the current page");
  const previewWidth = () => page.$eval("#search-preview", (el) => {
    const field = document.querySelector("#top-search-form").getBoundingClientRect();
    const preview = el.getBoundingClientRect();
    if (field.left !== preview.left || field.right !== preview.right) throw new Error("Search edges differ");
    return preview.width;
  });
  const expanded = await previewWidth();
  for (const query of ["", "a", "alpha"]) {
    if (query) await page.keyboard.type(query);
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => !document.querySelector("#search-preview"));
    await page.click(field);
    await page.waitForSelector("#search-preview");
    expect(await previewWidth() === expanded, `reopening "${query}" keeps the preview width`);
    if (query) {
      await page.$eval(field, (input) => input.select());
      await page.keyboard.press("Backspace");
    }
  }
  await page.click("#search-browse");
  await page.waitForFunction(() => window.nori.page === "search");
  expect(await page.$eval("#nav input", (input) => !input.value), "the browse action opens empty Search");
  await page.goBack();
  await page.waitForFunction(() => window.nori.page === "settings");
  await hash("#/search/light", "search");
  // The index can answer before the server. Wait for a seeded song in the list itself.
  await page.waitForFunction(() => {
    const titles = document.querySelectorAll("#main .few .title, #main .songs .title");
    return window.nori.searched?.query === "light" && [...titles].some((row) => row.textContent.includes("of First Light"));
  }, { timeout: 30000 });
  report.browse = { counts, search: (await facts()).searched };
  expect(report.browse.search.songs > 0, "a search finds songs");
}

if (!only || only.includes("lit")) {
  // A page lights the top bar's tab it was opened from, an album opened from Home keeps Home, and Back
  // and Forward find the tab each page was opened from.
  const id = album("Second Wind", "Alpha Waves");
  const lit = () => page.$$eval("#nav .tab.on", (t) => t.map((x) => x.getAttribute("href")));
  await hash("#/home", "home");
  const homeX = () => page.$eval("#nav [data-top=home]", (e) => e.getBoundingClientRect().left);
  const x = await homeX();
  expect(await page.$("#nav .back:disabled"), "Home keeps a disabled Back button");
  await hash(`#/album/${id}`, "album");
  expect((await homeX()) === x && !(await page.$("#main .page > .back")), "opening an album leaves the tabs in place with one way back");
  await page.click("#nav .back");
  await page.waitForFunction(() => window.nori.page === "home");
  await hash(`#/album/${id}`, "album");
  const fromHome = await lit();
  await hash("#/albums", "albums");
  await hash(`#/album/${id}`, "album");
  const fromAlbums = await lit();
  await page.goBack();
  await page.goBack();
  await page.waitForFunction(() => window.nori.page === "album", { timeout: 30000 });
  const back = await lit();
  report.lit = { fromHome, fromAlbums, back };
  expect(fromHome.join() === "#/home" && back.join() === "#/home", "an album opened from Home keeps Home lit, after Back too");
  expect(fromAlbums.join() === "#/library", "an album opened from Albums lights Library");
}

if (!only || only.includes("wash")) {
  await hash(`#/album/${album("Long Album", "Nori E2E")}`, "album");
  await page.waitForFunction(() => {
    const shell = document.querySelector(".shell");
    const page = shell?.style.getPropertyValue("--page");
    return page && page !== document.documentElement.style.getPropertyValue("--page") && !shell.getAnimations().some((a) => a.transitionProperty === "--page");
  }, { timeout: 30000 });
  const paper = await page.evaluate(() => ({
    album: getComputedStyle(document.querySelector(".shell")).getPropertyValue("--page").trim(),
    season: getComputedStyle(document.documentElement).getPropertyValue("--page").trim(),
    backdrop: !!document.querySelector(".head-wash"),
  }));
  report.wash = paper;
  expect(paper.album && paper.album !== paper.season && !paper.backdrop, "the album dyes the paper without a blurred header");
}

if (!only || only.includes("lists")) {
  // The Songs page's bar: an order picked lists the songs in it, picked again turns it around, kept by the
  // core; Favorites lists the starred alone. Genres come from the core in the page's order, each with songs. A
  // long playlist offers its filter, which narrows its rows. History reads.
  const titles = () => page.$$eval(".songs li .title", (t) => t.map((x) => x.textContent));
  const artists = () => page.$$eval(".songs li .artist", (t) => t.map((x) => x.textContent));
  const pickOrder = async (label, top = "songs") => {
    await page.click(".bar .chip.on");
    await page.waitForSelector(".popover .popover-item, dialog.menu .menu-item");
    const items = await page.$$(".popover .popover-item, dialog.menu .menu-item");
    const words = await Promise.all(items.map((b) => b.evaluate((x) => x.textContent.trim())));
    await page.evaluate(() => (window.nori.page = undefined));
    await items[words.indexOf(label)].click();
    await page.waitForFunction((t) => window.nori.page === t, { timeout: 30000 }, top);
    return words;
  };
  const sorted = (v, dir) => v.every((x, i) => i === 0 || dir * v[i - 1].localeCompare(x, undefined, { sensitivity: "base", numeric: true }) <= 0);
  // A page opened before the index filled shows what was there.
  await indexed();
  // The Library shortcut restores the last section, which earlier phases may have changed.
  await hash("#/all", "all");
  const libraryOrders = await pickOrder("Played", "all");
  expect(libraryOrders.join() === "Favorites,Played,Most played,Name,Random", "All offers Favorites, Played, Most played, Name and Random");
  await pickOrder("Name", "all");
  // Each shelf the core sends shows its items in its order, under its section's title.
  const shelfNames = (section) =>
    page.$$eval(`section[data-section=${section}] :is(.card .title, .song-shelf .title, .genre .name, .decade-stop)`, (t) => t.map((x) => x.textContent));
  const byName = async (reversed) => {
    const shelves = await read({ kind: "library", sort: "name", reversed });
    const arrow = await page.$(`.bar [aria-label="Sort by Name"] use[href="#i-arrow-${reversed ? "down" : "up"}"]`);
    const drawn = await Promise.all(shelves.map((s) => shelfNames(s.section)));
    const named = shelves.map((s) => s.items.map((x) => s.kind === "decades" ? `${x.start}s` : x.title ?? x.name));
    return arrow && named.length > 0 && named.every((names, i) => drawn[i].length === names.length && names.every((n, k) => n === drawn[i][k]));
  };
  // Cards of the order before fade out among the new ones: the shelves are looked at until they are gone.
  const showsByName = async (reversed) => {
    const until = Date.now() + 5000;
    while (!(await byName(reversed))) {
      if (Date.now() > until) return false;
      await new Promise((r) => setTimeout(r, 100));
    }
    return true;
  };
  expect(await showsByName(false), "All by name");
  await pickOrder("Name", "all");
  await hash("#/playlists", "playlists");
  await hash("#/home", "home");
  await hash("#/library", "playlists");
  await hash("#/all", "all");
  expect(await showsByName(true), "All remembers Name in reverse after leaving the page");
  // A shelf's title opens its section in that section's own order.
  await page.evaluate(() => (window.nori.page = undefined));
  await page.click("section[data-section=Albums] .section-title");
  await page.waitForFunction(() => window.nori.page === "albums", { timeout: 30000 });
  expect(!(await page.$('.bar [aria-label="Sort by Name"]')), "the Albums shelf opens Albums in its own order");
  await hash("#/all", "all");
  await pickOrder("Favorites", "all");
  await hash("#/songs", "songs");
  // Another order first: Title picked while in use would turn it around.
  const orders = await pickOrder("Album");
  await pickOrder("Title");
  const byTitle = await titles();
  await pickOrder("Artist");
  const byArtist = await artists();
  const kept = await ask("collection_order", "songs");
  await pickOrder("Artist");
  const reversed = await artists();
  const turned = await ask("collection_order", "songs");
  await pickOrder("Title");
  // Favorites is a switch in the Filter's sheet; on, its chip beside Filter turns it off again.
  await page.click(".bar .chip.filter");
  await page.waitForSelector("dialog input.switch");
  await page.evaluate(() => (window.nori.page = undefined));
  await page.click("dialog input.switch");
  await page.waitForFunction(() => window.nori.page === "songs", { timeout: 30000 });
  await page.keyboard.press("Escape");
  const favorites = await page.$$eval(".songs li", (l) => l.map((x) => ({ title: x.querySelector(".title")?.textContent, starred: !!x.querySelector(".starred") })));
  await page.click(".bar .active-filter");
  await hash("#/genres", "genres");
  const genreLines = () => page.$$eval(".lines li", (l) => l.map((x) => ({ name: x.querySelector(".name").textContent, count: Number(x.querySelector(".count").textContent) })));
  // The seed has just one genre, Test. Check the sort direction even when the rows cannot move.
  const genres = await genreLines();
  const bySongs = await page.$('.bar [aria-label="Sort by Songs"] use[href="#i-arrow-down"]');
  const expectedGenres = (await read({ kind: "genres", sort: "songs", reversed: false })).genres;
  const genreOrders = await pickOrder("Name", "genres");
  const genresByName = await genreLines();
  const byGenreName = await page.$('.bar [aria-label="Sort by Name"] use[href="#i-arrow-up"]');
  await pickOrder("Songs", "genres");
  const lists = (await read({ kind: "playlists" })).playlists;
  const long = lists.reduce((a, b) => (b.songCount > (a?.songCount ?? 0) ? b : a), undefined);
  await hash(`#/playlist/${long.id}`, "playlist");
  await page.waitForSelector(".filter input", { timeout: 10000 });
  const all = (await titles()).length;
  await page.type(".filter input", "Second Wind");
  // Typed a key at a time: until the rows are the whole words', not an answer to the first letters.
  await page.waitForFunction((n) => { const t = [...document.querySelectorAll(".songs li .title")].map((x) => x.textContent); return t.length > 0 && t.length < n && t.every((x) => x.includes("Second Wind")); }, { timeout: 10000 }, all).catch(() => {});
  const narrowed = await titles();
  await hash("#/history", "history");
  report.lists = { orders, kept, turned, favorites: favorites.length, genres, playlist: { name: long.name, all, narrowed: narrowed.length } };
  expect(orders.length === 8 && orders[0] === "Title", "the songs' eight orders, Title first");
  expect(byTitle.length > 0 && sorted(byTitle, 1), "the songs by title");
  expect(sorted(byArtist, 1) && kept.name === "ARTIST" && !kept.reversed, "the songs by artist, kept");
  expect(sorted(reversed, -1) && turned.reversed && turned.way === "down", "Artist again turns the order around");
  expect(favorites.some((f) => f.title === "Pale Song") && favorites.every((f) => f.starred), "Favorites lists the starred songs alone, Pale Song among them (tools/dev-server.sh stars it)");
  expect(genreOrders.join() === "Songs,Name", "Genres offers Songs and Name");
  expect(genres.some((g) => g.name === "Test") && genres.length === expectedGenres.length && genres.every((g, i) =>
    g.name === expectedGenres[i].name && g.count === expectedGenres[i].songCount && g.count > 0), "the genres with songs and their counts");
  expect(bySongs && genres.every((g, i) => i === 0 || genres[i - 1].count >= g.count), "the genres with the most songs first");
  expect(byGenreName && genresByName.length === genres.length && sorted(genresByName.map((g) => g.name), 1), "the genres by name");
  expect(all > 12 && narrowed.length > 0 && narrowed.every((t) => t.includes("Second Wind")), "a long playlist's filter narrows it");
  expect(!(await facts()).pageError, "History reads");
}

if (!only || only.includes("grouped")) {
  // A genre's page as Android's (every fixture is of genre Test): its picture and name, its views as three
  // pills, Albums first, each the Library's own list with the genre locked in its filter. The Albums view is
  // the Library's grid the pill counts, in the Library's order (one picked here is the Library's too), its
  // field finding albums; the Artists view, the Library's artists list of the genre's artists, its order the
  // Library's; the Songs view, its songs, a year from its Filter (which offers no genre) narrowing them and
  // Find too. The view left is kept for a decade's page, whose Albums pill counts its grid. The Library's own
  // lists still read whole.
  const SUMMARY = { albums: 1, artists: 1, songs: 1 };
  /** Whether the elements `sel` picks come to number from `lo` to `hi` within 10 s. */
  const comes = (sel, lo, hi = lo) => page.waitForFunction((s, l, h) => (n => n >= l && n <= h)(document.querySelectorAll(s).length), { timeout: 10000, polling: 50 }, sel, lo, hi).then(() => true, () => false);
  const texts = (sel) => page.$$eval(sel, (t) => t.map((x) => x.textContent.trim()));
  /** Types `text` in the list's own field, or empties it. */
  const find = (text) => page.$eval(".section-head input[type=search]", (i, t) => {
    i.value = t;
    i.dispatchEvent(new Event("input", { bubbles: true }));
  }, text);
  /** The rows the Filter offers (Genre, Year, ...), once it opens; closed again. */
  const filterRows = async () => {
    await page.click(".bar .chip.filter");
    await page.waitForFunction(() => [...document.querySelectorAll("dialog.menu button.group-row")].some((b) => b.textContent.includes("Year")), { timeout: 10000 }).catch(() => {});
    const rows = await texts("dialog.menu button.group-row");
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => !document.querySelector("dialog.menu"), { timeout: 5000 }).catch(() => {});
    return rows;
  };
  await indexed();
  await ask("songs_view", SUMMARY, "albums");
  await hash("#/genre/Test", "genre");
  await page.waitForSelector(".views .chip", { timeout: 10000 });
  const pills = await page.$$eval(".views .chip", (c) => c.map((x) => ({ text: x.textContent, on: x.classList.contains("on"), view: x.dataset.view })));
  const count = (view) => Number(pills.find((p) => p.view === view)?.text.match(/\d+/)?.[0] ?? 0);
  const hero = await page.$eval(".hero h1", (h) => h.textContent);
  const picture = await page.$eval(".hero .art img", (i) => !!i.getAttribute("src")).catch(() => false);
  // Albums: the Library's grid, in its order (Title, so the cards are one grid).
  await ask("album_order", "alphabeticalByName");
  await hash("#/genre/Test", "genre");
  const grid = (await comes(".grid .card", 2, 10000)) && (await comes(".grid .card", count("albums"))) ? count("albums") : (await texts(".grid .card .title")).length;
  const albumFacets = await filterRows();
  const titles = await texts(".grid .card .title");
  const typed = titles[titles.length - 1].slice(0, 4);
  await find(typed);
  const albumsFound = (await page.waitForFunction((t) => { const n = [...document.querySelectorAll(".grid .card .title")].map((x) => x.textContent.toLowerCase()); return n.length > 0 && n.length < document.querySelectorAll(".grid .card").length + 1 && n.every((x) => x.includes(t)); }, { timeout: 10000, polling: 50 }, typed.toLowerCase()).then(() => true, () => false)) ? await texts(".grid .card .title") : [];
  await find("");
  // An order picked from the bar: the Library's, kept for its own Albums page.
  await page.click(".bar .chip.on");
  await pickInMenu("Year");
  await page.waitForFunction(() => document.querySelector(".bar .chip.on")?.textContent.trim().startsWith("Year"), { timeout: 10000 }).catch(() => {});
  const albumOrder = (await ask("album_order", "")).name;
  const genreHash = await page.evaluate(() => location.hash);
  // Artists: the genre's, in the Library's artist order; one picked here is the Library's.
  await page.click('.views .chip[data-view="artists"]');
  const artistRows = (await comes(".names .name", count("artists"))) ? count("artists") : (await texts(".names .name")).length;
  const artistsBefore = await ask("collection_order", "artists");
  const artistTarget = artistsBefore.name === "name" ? "Most played" : "Name";
  await page.click(".sort-chip");
  await pickInMenu(artistTarget);
  await page.waitForFunction((t) => document.querySelector(".sort-chip")?.textContent.trim().startsWith(t), { timeout: 10000 }, artistTarget).catch(() => {});
  const artistsKept = await ask("collection_order", "artists");
  await page.click(".sort-chip");
  await pickInMenu("Name");
  // Songs: every one of the genre's; a year from the Filter narrows them, its chip takes it off; Find too.
  await page.click('.views .chip[data-view="songs"]');
  await page.waitForSelector(".songs li", { timeout: 10000 });
  await comes(".songs li", count("songs"));
  const rows = await page.$$eval(".songs li", (l) => l.length);
  const songFacets = await filterRows();
  await page.click(".bar .chip.filter");
  await page.waitForFunction(() => [...document.querySelectorAll("dialog.menu button.group-row")].some((b) => b.textContent.includes("Year")), { timeout: 10000 });
  for (const b of await page.$$("dialog.menu button.group-row")) if ((await b.evaluate((x) => x.textContent)).includes("Year")) await b.click();
  await page.waitForFunction(() => document.querySelectorAll("dialog.menu .group.scroll .group-row").length > 1, { timeout: 10000 });
  const year = await page.$$eval("dialog.menu .group.scroll .group-row", (r) => r[r.length - 1].textContent.trim());
  await page.$$eval("dialog.menu .group.scroll .group-row", (r) => r[r.length - 1].click());
  await page.waitForSelector("dialog.menu .text-action");
  await page.$$eval("dialog.menu .text-action", (b) => b[b.length - 1].click());
  await page.waitForSelector(".bar .active-filter", { timeout: 10000 });
  const yearRows = (await comes(".songs li", 1, rows - 1)) ? await page.$$eval(".songs li", (l) => l.length) : 0;
  const chip = await page.$eval(".bar .active-filter", (c) => c.textContent.trim());
  await page.click(".bar .active-filter");
  const unfiltered = await comes(".songs li", rows);
  const song = (await texts(".songs li .title"))[0];
  await find(song);
  const songsFound = (await comes(".songs li", 1, rows - 1)) ? await texts(".songs li .title") : [];
  const view = (await ask("songs_view", SUMMARY)).shown;
  // A decade's page opens in the view left; its Albums pill counts its grid.
  const decade = 2000;
  await hash(`#/decade/${decade}`, "decade");
  await page.waitForSelector(".views .chip", { timeout: 10000 });
  const decadeShown = await page.$eval(".views .chip.on", (c) => c.dataset.view);
  const decadeSongs = (await comes(".songs li", 1, 10000)) ? await page.$$eval(".songs li", (l) => l.length) : 0;
  const decadePills = await page.$$eval(".views .chip", (c) => c.map((x) => ({ text: x.textContent, view: x.dataset.view })));
  const decadeCount = (v) => Number(decadePills.find((p) => p.view === v)?.text.match(/\d+/)?.[0] ?? -1);
  await page.click('.views .chip[data-view="albums"]');
  const decadeGrid = (await comes(".grid .card", decadeCount("albums"))) ? decadeCount("albums") : (await texts(".grid .card .title")).length;
  await ask("songs_view", SUMMARY, "albums");
  // The Library's own lists, whole: more albums than the genre's? as many at least; its Albums in the order picked.
  await hash("#/albums", "albums");
  const libraryAlbums = (await comes(".grid .card", 1, 100000)) ? (await texts(".grid .card .title")).length : 0;
  const libraryOrder = await page.$eval(".bar .chip.on", (c) => c.textContent.trim());
  await hash("#/artists", "artists");
  const libraryArtists = (await comes(".names .name", 1, 100000)) ? (await texts(".names .name")).length : 0;
  await hash("#/songs", "songs");
  const librarySongs = (await comes(".songs li", 1, 100000)) ? (await texts(".songs li")).length : 0;
  await ask("album_order", "alphabeticalByName");
  report.grouped = { pills, hero, picture, grid, albumFacets, typed, albumsFound: albumsFound.length, albumOrder, genreHash, artistRows, artistsBefore, artistsKept, rows, songFacets, year, yearRows, chip, song, songsFound: songsFound.length, view, decadeShown, decadeSongs, decadePills, decadeGrid, libraryAlbums, libraryOrder, libraryArtists, librarySongs };
  expect(pills.length === 3 && pills.map((p) => p.view).join() === "albums,artists,songs" && pills[0].on && /^Albums \d+$/.test(pills[0].text) && /^Artists \d+$/.test(pills[1].text) && /^Songs \d+$/.test(pills[2].text), "a genre's views as three tabs, Albums shown first");
  expect(hero === "Test" && picture, "the genre's head: its picture and name");
  expect(grid > 1 && grid === count("albums"), "the Albums view: the Library's grid, as many albums as its pill says");
  expect(albumFacets.length > 0 && !albumFacets.some((r) => r.includes("Genre")), "the Albums Filter offers no genre: the page's is locked");
  expect(albumsFound.length > 0 && albumsFound.length < grid, "the Albums field finds the genre's albums");
  expect(albumOrder === "byYear" && genreHash === "#/genre/Test", "an album order picked on the genre is the Library's, and the page stays");
  expect(artistRows > 0 && artistRows === count("artists"), "the Artists view lists as many artists as its pill says");
  expect(artistsKept.name === (artistTarget === "Name" ? "name" : "frequent"), "an artist order picked on the genre is the Library's");
  expect(rows === count("songs") && yearRows > 0 && chip === year && unfiltered, "the Songs view lists every song, a year from its Filter narrows them, its chip takes it off");
  expect(!songFacets.some((r) => r.includes("Genre")), "the Songs Filter offers no genre");
  expect(songsFound.length > 0 && songsFound.every((t) => t.includes(song)), "Find narrows the genre's songs");
  expect(view === "songs" && decadeShown === "songs" && decadeSongs > 0 && decadeSongs === decadeCount("songs"), "a decade's page opens in the view left on a genre's, its songs as its pill counts");
  expect(decadeGrid > 0 && decadeGrid === decadeCount("albums"), "a decade's Albums view: as many albums as its pill says");
  expect(libraryAlbums >= grid && libraryOrder.startsWith("Year") && libraryArtists >= artistRows && librarySongs >= rows, "the Library's own lists still read whole, its Albums in the order picked on the genre");
}

if (!only || only.includes("profile")) {
  // The saved profiles as Android lists them, each entry clicked: a profile's icon picked from its mark (the
  // picker draws every icon, the one shown checked), a profile added, opened from its row, renamed, edited
  // (its form filled from it, its scrobbling switched, Add scrobbler offering the services, Save keeping the
  // one in use), joined with the first into a group whose dialog stays as members change, opened, and removed
  // while in use (the other opens again).
  await hash("#/settings/Servers", "settings");
  const first = await openProfile();
  const pick = async (id, icon) => {
    await page.click(`${profileRow(id)} .mark`);
    await page.waitForSelector("#profile-icons button[data-icon]");
    const drawn = await page.$$eval("#profile-icons button[data-icon]", (b) => b.map((x) => ({ icon: x.dataset.icon, on: x.getAttribute("aria-checked") === "true", glyph: !!x.querySelector("use") && !!document.querySelector(x.querySelector("use").getAttribute("href")) })));
    await page.click(`#profile-icons button[data-icon=${icon}]`);
    await page.waitForFunction((r, i) => !document.querySelector("#profile-icons") && document.querySelector(`${r} .mark [data-icon=${i}]`), { timeout: 10000 }, profileRow(id), icon);
    return drawn;
  };
  const { icons } = await profiles();
  const other = icons.findLast((i) => i !== first.icon);
  const drawn = await pick(first.id, other);
  const kept = await openProfile();
  await pick(first.id, first.icon);
  // Added: the same server at another address is a profile of its own, open from now on.
  const second = await addProfile();
  await switchTo(first.id);
  await profilesListed(2, first.id);
  // Both active and inactive rows edit without switching the library.
  await page.click(`${profileRow(first.id)} .opens`);
  await page.waitForSelector("#profile-form");
  await page.goBack();
  await page.waitForSelector("#profiles");
  await page.click(`${profileRow(second.id)} .opens`);
  await page.waitForFunction((a) => document.querySelector("[data-field=url]")?.value === a, { timeout: 10000 }, secondAddress);
  const form = await page.$$eval("#profile-form [data-field], [form=profile-form][data-field]", (f) => Object.fromEntries(f.map((x) => [x.dataset.field, x.value])));
  await page.$eval("#profile-form [data-field=name]", (f) => { f.value = "Second Door"; f.dispatchEvent(new Event("input", { bubbles: true })); });
  expect((await openProfile()).id === first.id, "editing another profile leaves the active library alone");
  const itself = async (id) => (await ask("scrobblers", id)).itself?.on;
  const was = await itself(second.id);
  await page.click("#scrobble-itself input");
  await page.waitForFunction(async (id, w) => window.unpack(await window.ask("scrobblers", id)).itself?.on === !w, { timeout: 10000 }, second.id, was);
  const firstKept = await itself(first.id);
  await page.click("#scrobble-itself input");
  await page.waitForFunction(async (id, w) => window.unpack(await window.ask("scrobblers", id)).itself?.on === w, { timeout: 10000 }, second.id, was);
  await page.click("#add-scrobbler-row");
  await page.waitForSelector("#add-scrobbler [data-kind]");
  const services = await page.$$eval("#add-scrobbler [data-kind]", (b) => b.map((x) => x.dataset.kind));
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector("#add-scrobbler"));
  // Out from under the player bar, which the page scrolls under.
  await page.$eval("#profile-save", (e) => e.scrollIntoView({ block: "center" }));
  await page.click("#profile-save");
  await page.waitForSelector("#profiles");
  // Saved, the profile in use stays in use.
  await profilesListed(2, first.id);
  expect((await profiles()).list.find((p) => p.id === second.id).label === "Second Door", "Save also renames the edited profile");
  // The list shows one profile for both libraries. Its sheet edits accounts without switching.
  const { group: both, members, named: membersNamed } = await makeGroup("Both Doors", [first.id, second.id]);
  const member = (id) => `[data-member="${id}"]`;
  const raised = () => page.waitForFunction(() => {
    const sheet = document.querySelector("#profile-group[open]");
    return sheet && getComputedStyle(sheet).transform === "none";
  });
  const openGroup = async () => {
    await page.click(`${profileRow(both.id)} .opens`);
    await raised();
  };
  const closeGroup = async () => {
    await page.keyboard.press("Escape");
    await page.waitForSelector("#profile-group", { hidden: true });
  };
  const choose = async (id, label) => {
    await raised();
    await page.click(`${member(id)} [aria-haspopup=menu]:enabled`);
    await pickInMenu(label);
  };
  expect(!(await page.$(profileRow(first.id))) && !(await page.$(profileRow(second.id))), "the profile list contains only the group");
  await openGroup();
  await page.click(`${member(second.id)} .words`);
  await page.waitForSelector("#profile-form");
  expect((await openProfile()).id === both.id, "editing a member keeps the group active");
  await page.goBack();
  await raised();
  await choose(second.id, "Use for playback only");
  await page.waitForSelector(`[data-role=playback] ${member(second.id)}`);
  expect(!(await page.$("#profile-group [data-handle]")), "each role has one account and no reorder handles");
  await raised();
  await page.click(`${member(first.id)} [aria-haspopup=menu]`);
  await page.waitForSelector(".popover .popover-item");
  const canHide = await page.$$eval(".popover .popover-item", (items) => items.some((item) => item.textContent.trim() === "Use for playback only"));
  expect(!canHide, "the last library cannot be hidden");
  await page.keyboard.press("Escape");
  await page.waitForSelector(".popover", { hidden: true });
  await choose(second.id, "Show in library");
  await page.waitForSelector(`[data-role=library] ${member(second.id)} [data-handle]:enabled`);
  await raised();
  await drag(`${member(second.id)} [data-handle]`, `${member(first.id)} [data-handle]`);
  const movedUp = await membersAre(both.id, [second.id, first.id]);
  await page.waitForSelector(`[data-at="0"]${member(second.id)} [data-handle]:enabled`);
  await raised();
  await drag(`${member(second.id)} [data-handle]`, `${member(second.id)} [data-handle]`);
  const droppedElsewhere = await membersOf(both.id);
  await choose(first.id, "Move out of group");
  const takenOut = await membersAre(both.id, [second.id]);
  await page.waitForSelector(profileRow(first.id));
  await choose(second.id, "Move out of group");
  await page.waitForSelector("#confirm");
  await page.click("#confirm .end .text-action:not(#confirm-yes)");
  await page.waitForSelector("#confirm", { hidden: true });
  const lastKept = await membersOf(both.id);
  await closeGroup();
  await openGroup();
  expect(!!(await page.$(member(second.id))) && !(await page.$(member(first.id))), "the reopened sheet reflects the saved membership");
  await page.click("#group-add-profile");
  await page.waitForSelector(".popover .popover-item.profile");
  await page.click(".popover .popover-item.profile");
  await page.waitForSelector(`[data-role=library] ${member(first.id)}`);
  await choose(first.id, "Move out of group");
  await page.waitForSelector(profileRow(first.id));
  await closeGroup();
  await drag(`${profileRow(first.id)} .opens`, `${profileRow(both.id)} .opens`);
  const draggedIn = (await membersAre(both.id, [second.id, first.id])) === [second.id, first.id].join();
  const made = (await profiles()).list.find((p) => p.kind === "group");
  await switchTo(made.id);
  // Three saved profiles, one visible group.
  await profilesListed(3, made.id);
  const groupAlbums = (await read({ kind: "albums", sort: "alphabeticalByName", size: 5, offset: 0 })).albums?.length ?? 0;
  await removeProfile(made.id);
  // The group in use gone, the first profile listed opens and the list is drawn again over it: the second,
  // its members back on their own in its place.
  await profilesListed(2, second.id);
  // Removed while in use: the first opens, and its library reads.
  await removeProfile(second.id);
  await profilesListed(1, first.id);
  const albumsAfter = (await read({ kind: "albums", sort: "alphabeticalByName", size: 5, offset: 0 })).albums?.length ?? 0;
  report.profile = { had: first.icon, icons: drawn.length, picked: kept.icon, back: (await openProfile()).icon, form, services, albumsAfter, group: { members, movedUp, takenOut, droppedElsewhere, lastKept, named: membersNamed, sub: made.members, albums: groupAlbums } };
  expect(drawn.length === 8 && drawn.map((d) => d.icon).join() === icons.join(), "the icon picker draws every icon in the core's order");
  expect(drawn.filter((d) => d.on).map((d) => d.icon).join() === first.icon, "the icon picker checks the icon shown");
  expect(drawn.every((d) => d.icon === "Letter" || d.glyph), "every face and the server's mark has its glyph in the sprite");
  expect(kept.icon === other && report.profile.back === first.icon, "a picked icon is kept, and the one before comes back");
  expect(members.join() === [first.id, second.id].join() && membersNamed === "Both Doors", "a new group holds the profiles dragged onto it, in that order");
  expect(movedUp === [second.id, first.id].join() && droppedElsewhere === movedUp, "a member dragged over another goes before it, and nothing moves when it's let go where it was");
  expect(takenOut === second.id, "a member moved out of a group goes back on its own");
  expect(lastKept === second.id, "moving the last member out asks first to remove the group, and Cancel keeps it");
  expect(draggedIn, "a lone profile dragged from its label onto a group's row joins it");
  expect(made.members.length === 2, "the group's row names both members");
  expect(groupAlbums > 0, "an open group reads its members' library");
  expect(form.url === secondAddress && form.user === "admin", "Edit's form is filled from the profile");
  expect(firstKept === true, "scrobbling switched on one profile leaves another's");
  expect(services.length === 3, "Add scrobbler offers the services");
  expect(albumsAfter > 0, "the profile open after a removal reads its library");
}

/** Plays album `id` from song `at` with a click, as a person would. */
async function playAlbum(id, at = 0) {
  await hash(`#/album/${id}`, "album");
  const t0 = Date.now();
  await (await page.$$(".songs li .play"))[at].click();
  // The player module answers once the first Play has started it.
  await page.waitForFunction(async (a, i) => { const n = await window.now(); return window.nori.playerSwitchMs !== undefined && n?.song?.albumId === a && n.index === i && ((await window.nori.heard?.())?.seconds ?? 0) > 0; }, { timeout: 60000, polling: 50 }, id, at).catch(async (e) => {
    console.error(`album ${id} from song ${at} not heard`, await page.evaluate(async () => {
      const n = await window.now();
      return JSON.stringify({ state: n.state, index: n.index, album: n.song?.albumId, song: n.song?.title, positionMs: n.positionMs, device: n.device, queue: n.queue.length, switchMs: window.nori.playerSwitchMs, heard: await window.nori.heard?.(), error: window.nori.error });
    }), logs);
    throw e;
  });
  return Date.now() - t0;
}

// The player module is loaded in the background once the first page shows, before any Play.
await page.waitForFunction(() => window.nori.playerReadyAt !== undefined, { timeout: 60000 });
const loaded = await facts();
report.player = { early: loaded.playerEarly, readyAtMs: loaded.playerReadyAt, switchMs: loaded.playerSwitchMs, heardBefore: loaded.heard?.seconds ?? 0 };
expect(loaded.playerEarly && !loaded.heard, "the player worker is up before any Play");

/** After the other phases (one tab owns the databases): a fresh page at `at` (another server, such as
 * `web/serve.py --kbps --files-kbps`, for a slow network) that plays a song as soon as its first page shows, while
 * the player module may still load. */
async function early(at) {
  const p = await browser.newPage();
  p.on("pageerror", (e) => logs.push(`early pageerror: ${e}`));
  await p.setViewport({ width: 390, height: 844, isMobile: true, hasTouch: true });
  await p.setCacheEnabled(false);
  await p.goto(at, { waitUntil: "load" });
  await p.waitForFunction(() => window.nori?.coreMs !== undefined, { timeout: 120000 });
  await signIn(p, 120000);
  const shown = await p.evaluate(() => performance.now());
  const id = album("Second Wind", "Alpha Waves");
  await p.evaluate((x) => (location.hash = `#/album/${x}`), id);
  await p.waitForSelector(".songs li .play");
  // A restored queue already shows the fixed mini-player on a phone.
  await p.$eval(".songs li .play", (e) => e.scrollIntoView({ block: "center" }));
  const before = await p.evaluate(() => window.nori.playerReadyAt);
  const clicked = await p.evaluate(() => performance.now());
  await (await p.$$(".songs li .play"))[0].click();
  await p.waitForFunction(async () => ((await window.nori.heard?.())?.seconds ?? 0) > 2, { timeout: 120000, polling: 50 }).catch(async (e) => {
    console.error("early playback", await p.evaluate(async () => {
      const n = await window.now();
      const f = window.nori;
      return { playerReadyAt: f.playerReadyAt, heard: await f.heard?.(), error: f.error, crashes: f.crashes, state: n.state, positionMs: n.positionMs, queue: n.queue.length, song: n.song?.title };
    }), logs);
    throw e;
  });
  const f = await p.evaluate(() => JSON.parse(JSON.stringify(window.nori)));
  const n = await p.evaluate(() => window.now());
  const songs = (await p.evaluate(async (x) => (await window.read({ kind: "album", id: x })).songs.length, id));
  await p.close();
  return { playerLoadMs: Math.round(f.playerReadyAt - shown), playedDuringLoad: before === undefined, clickToReadyMs: Math.round(f.playerReadyAt - clicked), queue: n.queue.length, albumSongs: songs, index: n.index, state: n.state };
}

if (!only || only.includes("play")) {
  const firstSoundMs = await playAlbum(album("Second Wind", "Alpha Waves"));
  const before = (await facts()).heard;
  await heardFor(10, before);
  const after = (await facts()).heard;
  const n = await now();
  expect(firstSoundMs < 1000, "the first Play sounds within a second");
  report.play = { firstSoundMs, song: n.song?.title, codecs: (await facts()).codecs, heardS: Math.round(after.seconds - before.seconds), dry: after.dry - before.dry, underruns: n.underruns };
  expect(after.seconds - before.seconds > 9 && after.dry === before.dry, "ten seconds play without running dry");
  // The album's Play is Pause while the queue it started sounds: a press pauses there, the next goes on.
  const pressed = async (state, label) => {
    await page.click(".hero [data-key-play]");
    await page.waitForFunction(async (s, l) => (await window.now())?.state === s && document.querySelector(".hero [data-key-play]").textContent.trim() === l, { timeout: 10000, polling: 100 }, state, label).catch(() => {});
    const { state: is, id, positionMs } = await now();
    return { is, id, positionMs, label: await page.$eval(".hero [data-key-play]", (b) => b.textContent.trim()) };
  };
  const reads = await page.$eval(".hero [data-key-play]", (b) => b.textContent.trim());
  const [held, goes] = [await pressed("Paused", "Play"), await pressed("Playing", "Pause")];
  report.play.press = { reads, held, goes };
  expect(reads === "Pause" && held.is === "Paused" && held.label === "Play" && goes.is === "Playing" && goes.label === "Pause" && goes.id === n.id && goes.positionMs >= held.positionMs, "an album's Play pauses and resumes the queue it started");
}

if (!only || only.includes("recolor")) {
  // The appearance changed under an open page (the system going dark, then Midnight set): every layer
  // (the paper, the page's words, Home's mix cards, the full player and the cover's wash behind it)
  // recolors together and ends as the same view loaded fresh in that appearance.
  if (!(await now())?.song) await playAlbum(album("Second Wind", "Alpha Waves"));
  await ask("pause");
  const views = {
    home: { open: () => hash("#/home", "home"), layers: { paper: "html", page: ".shell", heading: "main h1", mix: ".mix", mixWords: ".mix .title" } },
    // The bar draws its song once the player has it again: its cover is clicked until the player opens.
    player: { open: () => page.waitForFunction(() => document.querySelector("#full") || void document.querySelector("#bar .art")?.click(), { timeout: 30000, polling: 200 }), layers: { paper: "html", full: "#full", fullWords: "#full .title" } },
  };
  /** Each layer's background and color now, and the middle of the full player's wash. */
  const colors = (layers) =>
    page.evaluate((l) => {
      const out = {};
      for (const [k, sel] of Object.entries(l)) {
        const e = document.querySelector(sel);
        out[k] = e ? `${getComputedStyle(e).backgroundColor} ${getComputedStyle(e).color}` : null;
      }
      const wash = document.querySelector("#full canvas.wash");
      if (wash) out.wash = [...wash.getContext("2d").getImageData(wash.width >> 1, wash.height >> 1, 1, 1).data].join();
      return out;
    }, layers);
  /** Opens `view` in a page loaded fresh in the appearance worn now, once it has its colors. */
  async function fresh(view) {
    await page.reload({ waitUntil: "load" });
    await page.waitForFunction(() => window.nori?.page !== undefined, { timeout: 60000 });
    await views[view].open();
    await page.waitForFunction((sels) => sels.every((s) => document.querySelector(s)), { timeout: 30000 }, Object.values(views[view].layers));
  }
  /** Until two readings 400 ms apart agree: whatever was changing has settled. */
  async function settled(layers) {
    let last = await colors(layers);
    for (;;) {
      await new Promise((r) => setTimeout(r, 400));
      const now_ = await colors(layers);
      if (JSON.stringify(now_) === JSON.stringify(last)) return now_;
      last = now_;
    }
  }
  /** Switches the appearance with `change` while `view` is open: when each layer settled after the first
   * frame anything changed, ms, and the colors it ended on. */
  async function switched(view, change) {
    const { layers } = views[view];
    await page.evaluate((l) => {
      const frames = (window.__recolor = []);
      const t0 = performance.now();
      const step = () => {
        const f = { t: performance.now() - t0 };
        for (const [k, sel] of Object.entries(l)) {
          const e = document.querySelector(sel);
          f[k] = e ? `${getComputedStyle(e).backgroundColor} ${getComputedStyle(e).color}` : null;
        }
        frames.push(f);
        if (performance.now() - t0 < 2500) requestAnimationFrame(step);
      };
      requestAnimationFrame(step);
    }, layers);
    await change();
    const ended = await settled(layers);
    const frames = await page.evaluate(() => window.__recolor);
    const moved = frames.findIndex((f) => Object.keys(layers).some((k) => f[k] !== frames[0][k]));
    const at = {};
    for (const k of Object.keys(layers)) {
      // A layer the change leaves as it was (Night's ink is Midnight's).
      if (frames[0][k] === null || frames[0][k] === frames.at(-1)[k]) continue;
      let i = frames.length - 1;
      while (i > 0 && frames[i - 1][k] === frames.at(-1)[k]) i--;
      at[k] = Math.round(frames[i].t - frames[Math.max(moved, 0)].t);
    }
    return { at, ended };
  }
  const scheme = (dark) => page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: dark ? "dark" : "light" }]);
  const appearance = async (theme) => {
    await ask("setting", "theme", theme);
    await page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  };
  report.recolor = {};
  for (const view of Object.keys(views)) {
    for (const [name, before, change] of [
      ["system dark", () => Promise.all([ask("setting", "theme", "SYSTEM"), scheme(false)]), () => scheme(true)],
      ["system light", () => Promise.all([ask("setting", "theme", "SYSTEM"), scheme(true)]), () => scheme(false)],
      ["midnight", () => ask("setting", "theme", "LIGHT"), () => appearance("MIDNIGHT")],
      ["night from midnight", () => ask("setting", "theme", "MIDNIGHT"), () => appearance("DARK")],
    ]) {
      await before();
      await fresh(view);
      await settled(views[view].layers);
      const { at, ended } = await switched(view, change);
      await fresh(view);
      const loaded = await settled(views[view].layers);
      const stale = Object.keys(loaded).filter((k) => loaded[k] !== ended[k]);
      const times = Object.values(at);
      const spread = Math.max(...times) - Math.min(...times);
      report.recolor[`${view}, ${name}`] = { settledMs: at, spread, stale };
      expect(!stale.length, `${view}, ${name}: switched live it ends as loaded fresh (${stale.map((k) => `${k}: ${ended[k]} vs ${loaded[k]}`).join("; ")})`);
      expect(spread <= 200, `${view}, ${name}: every layer recolors together (settled at ${JSON.stringify(at)} ms)`);
    }
  }
  await page.emulateMediaFeatures([]);
  await ask("setting", "theme", "SYSTEM");
  await page.reload({ waitUntil: "load" });
  await page.waitForFunction(() => window.nori?.page !== undefined, { timeout: 60000 });
}

/** Opens pane `name` (lyrics, queue, devices, jam) in the side sheet, from the player bar. */
async function pane(name, p = page) {
  if (!(await p.$(`#side #${name}`))) await p.click(`#bar [data-pane=${name}]`);
  await p.waitForSelector(`#side #${name}`);
  // The pane and main column slide independently. A previous opening can have the same left edge.
  await p.waitForFunction(() => ["#side", "#main"].every((selector) =>
    document.querySelector(selector)?.getAnimations().every((a) => !a.pending && a.playState !== "running"),
  ));
}

/** Closes the side pane a phase left open: it floats over the page's own buttons. */
async function noPane(p = page) {
  const open = await p.$("#bar [data-pane][aria-pressed=true]");
  if (open) await open.click();
  await p.waitForFunction(() => !document.querySelector("#bar [data-pane][aria-pressed=true]"));
}

if (!only || only.includes("lyrics")) {
  // Long Track 05, the first with synced lyrics beside it.
  await playAlbum(album("Long Album", "Nori E2E"), 4);
  await pane("lyrics");
  await page.waitForFunction(() => window.nori.lyrics, { timeout: 30000 });
  // The clock keeps highlighting lines while the listener reads ahead.
  await page.waitForSelector("#side #lyrics .line.on");
  const first = (await facts()).lyricLine;
  await page.hover("#side #lyrics");
  await page.mouse.wheel({ deltaY: 400 });
  await page.waitForSelector("#side #lyrics .follow");
  const place = () => page.$eval("#side #lyrics .lines", (e) => e.getBoundingClientRect().top);
  const held = await place();
  await page.waitForFunction((line) => window.nori.lyricLine > line, { timeout: 15000 }, first);
  const lit = [first, (await facts()).lyricLine];
  report.lyrics = { lyrics: (await facts()).lyrics, lit };
  expect((await place()) === held, "the next line leaves the lyrics where they were scrolled");
  const position = (await now()).positionMs;
  await page.click("#side #lyrics .follow");
  await page.waitForFunction(() => {
    const view = document.querySelector("#side #lyrics");
    const line = view.querySelector(".line.on");
    return !view.querySelector(".follow") && line && Math.abs(line.getBoundingClientRect().top - view.getBoundingClientRect().top - view.clientHeight / 3) < 2;
  });
  const returned = (await now()).positionMs;
  expect(returned >= position && returned - position < 2000, "following lyrics leaves playback alone");
  // A later line clicked lights at once and plays from where it is sung (the lyrics' timing applied);
  // Enter on a focused line does the same.
  const lines = report.lyrics.lyrics.lines;
  const later = Math.min(Math.max(...lit) + 4, lines - 2);
  const tapped = await page.evaluate((k) => {
    const [t, at] = [window.nori.audioTime, performance.now()];
    document.querySelector(`.lyrics .line[data-i="${k}"]`).click();
    return { t, at };
  }, later);
  await page.waitForFunction((k) => window.nori.lyricLine === k, { timeout: 2000, polling: "raf" }, later).catch(() => {});
  const litMs = Math.round((await page.evaluate(() => performance.now())) - tapped.at);
  await page.waitForFunction(async (t) => ((await window.nori.heard?.())?.freshAt ?? 0) > t, { timeout: 5000, polling: 20 }, tapped.t).catch(() => {});
  const tapHeard = (await facts()).heard.freshAt;
  await new Promise((r) => setTimeout(r, 1000));
  const [landed, at, sought] = await page.evaluate(async () => [(await window.now()).positionMs, window.nori.audioTime, window.nori.tapped?.ms]);
  const enter = later + 1;
  await page.focus(`.lyrics .line[data-i="${enter}"]`);
  await page.keyboard.press("Enter");
  await page.waitForFunction((k) => window.nori.lyricLine === k, { timeout: 2000, polling: 50 }, enter).catch(() => {});
  report.lyrics.tap = { line: later, litMs, heardMs: Math.round((tapHeard - tapped.t) * 1000), soughtMs: sought, placeMs: Math.round(landed - (sought + (at - tapHeard) * 1000)), enterLit: (await facts()).lyricLine === enter };
  const tap = report.lyrics.tap;
  expect(tap.litMs < 100 && tap.heardMs >= 0 && tap.heardMs < FADE_MS + 100 && Math.abs(tap.placeMs) < 100 && tap.enterLit, "a lyric line clicked or entered lights at once and is heard from where it is sung");
  // Pausing replaces the song object, but the listener is still reading the same song.
  await page.hover("#side #lyrics");
  await page.mouse.wheel({ deltaY: -400 });
  await page.waitForSelector("#side #lyrics .follow");
  const back = await place();
  await page.click("#bar [aria-label=Pause]");
  await page.waitForSelector("#bar [aria-label=Play]");
  expect((await place()) === back && !!(await page.$("#side #lyrics .follow")), "pausing the same song keeps the reading position");
  await page.click("#bar [aria-label=Play]");
  await page.waitForSelector("#bar [aria-label=Pause]");
  await page.click("#bar [data-pane=lyrics]");
}

if (!only || only.includes("skip")) {
  await playAlbum(album("Second Wind", "Alpha Waves"));
  const a = await now();
  await ask("next");
  await atIndex(1);
  const b = await now();
  await ask("previous");
  await atIndex(0);
  const c = await now();
  report.skip = { start: a.index, afterNext: b.index, afterPrevious: c.index };
  expect(a.index === 0 && b.index === 1 && c.index === 0, "next and previous move through the queue");
}

if (!only || only.includes("end")) {
  // A seek to 60 ms before the queue's end: fewer frames are left than the worklet starts on after a flush,
  // and it plays them and the player ends. Track 2 is FLAC, its length exact.
  await ask("setting", "autoFill", "OFF");
  const song = (await read({ kind: "album", id: album("Second Wind", "Alpha Waves") })).songs[1];
  await page.evaluate((songs) => window.ask("play", window.pack(songs), 0, false, "", ""), [song]);
  await page.waitForFunction(async () => ((await window.nori.heard?.())?.seconds ?? 0) > 0 && (await window.now())?.state === "Playing", { timeout: 30000, polling: 100 });
  const sought = await page.evaluate(() => window.nori.audioTime);
  await ask("seek", song.duration * 1000 - 60);
  const ended = await page.waitForFunction(async () => (await window.now())?.state === "Ended", { timeout: 10000, polling: 100 }).then(() => true, () => false);
  const heard = (await facts()).heard;
  report.end = { ended, state: (await now()).state, freshAt: heard?.freshAt, sought };
  await ask("setting", "autoFill", "SONGS");
  expect(ended && heard?.freshAt > sought, "a seek to just before the queue's end plays its last frames and ends");
}

if (!only || only.includes("stats")) {
  // History's Listening stats, as Android's: this device's year first, its plays and six numbers; All
  // devices asks the server account's plays and counts no skips.
  await hash("#/history", "history");
  await page.evaluate(() => (window.nori.page = undefined));
  await page.click('a.text-action[href="#/stats"]');
  await page.waitForFunction(() => window.nori.page === "stats", { timeout: 30000 });
  await page.waitForSelector(".choices-bar .chip.on");
  const chips = () => page.$$eval(".choices-bar .chip", (c) => c.filter((x) => x.classList.contains("on")).map((x) => x.textContent.trim()));
  const shown = () => page.evaluate(() => ({ plays: Number(document.querySelector(".plays")?.textContent), tiles: [...document.querySelectorAll(".tiles li span")].map((x) => x.textContent), note: !!document.querySelector(".note") }));
  const device = { on: await chips(), ...(await shown()) };
  await page.evaluate(() => (window.nori.page = undefined));
  await (await page.$$(".choices-bar .chip"))[1].click();
  await page.waitForFunction(() => window.nori.page === "stats" && !!document.querySelector(".note"), { timeout: 30000 });
  const server = { on: await chips(), ...(await shown()) };
  report.stats = { device, server };
  expect(device.on.join() === "This device,Year", "the stats open on this device's year");
  expect(device.tiles.includes("skips") && device.tiles.length === 6, "this device's plays and six numbers, skips among them");
  expect(server.on.join() === "All devices,Year" && server.note && !server.tiles.includes("skips") && server.tiles.length === 5, "All devices says what the server counts, and counts no skips");
  expect(!(await facts()).pageError, "the stats read");
}

if (!only || only.includes("queue")) {
  // A song still to come taken out by its row's button (the song heard has none); a row's menu is the
  // song's own.
  await playAlbum(album("Second Wind", "Alpha Waves"));
  await pane("queue");
  await page.waitForSelector("#queue .row.current");
  // The page already holds the rows. A status read can acknowledge them, while
  // a caller without a snapshot always receives a complete queue.
  const snapshot = await page.evaluate(async () => {
    // Give the test requests their own range above the page's sequence.
    const request = 1_000_000;
    const full = window.unpack(await window.ask("now", request));
    const status = window.unpack(await window.ask("now", request + 1, request));
    return { rows: full.queue.length, unchanged: status.queue === null };
  });
  expect(snapshot.rows > 1 && snapshot.unchanged, "status leaves the queue on the page");
  // Over the rows, the album what plays next comes from; the song heard's cover under the playing bars;
  // each row's second line its artist, then its album.
  const from = await page.$eval(".from", (e) => e.textContent.trim());
  const bars = await page.$$eval("#queue .row .now .bars", (b) => b.map((x) => x.closest(".row").classList.contains("current")));
  const line = await page.$eval("#queue .row.current .sub", (e) => e.textContent.replace(/\s+/g, " ").trim());
  const before = (await now()).queue;
  const heardHasNone = !(await page.$("#queue .row.current button[aria-label='Remove']"));
  const later = "#queue .row:not(.current):not(.past)";
  await page.click(later, { button: "right" });
  await page.waitForSelector("dialog.menu .menu-item, .popover .popover-item");
  const lines = await page.$$eval("dialog.menu .menu-item, .popover .popover-item", (b) => b.map((x) => x.textContent));
  await page.keyboard.press("Escape");
  const title = await page.$eval(`${later} .title`, (e) => e.textContent);
  await page.hover(later);
  await page.click(`${later} button[aria-label='Remove']`);
  await page.waitForFunction(async (n) => (await window.now()).queue.length === n, { timeout: 10000, polling: 100 }, before.length - 1).catch(() => {});
  const after = (await now()).queue;
  // Under the header, autoplay and AutoMix, then shuffle and repeat; the shuffle pill shuffles, and the +
  // glyph and repeat line up over the row buttons.
  const pills = await page.$$eval(".modes .mode", (b) => b.map((x) => x.dataset.setting ?? x.getAttribute("aria-label")));
  const edges = await page.evaluate(() => {
    const box = (q) => document.querySelector(q).getBoundingClientRect();
    const ring = box(".keep .icon");
    const repeat = box(".modes .mode:last-child .icon");
    return {
      ring: ring.right - (ring.width * 1.25) / 24,
      addCenter: ring.left + ring.width / 2,
      repeatCenter: repeat.left + repeat.width / 2,
      pillsLeft: box(".modes .mode").left,
      pillsRight: repeat.right,
      cover: box("#queue .row .art").left,
      buttons: box("#queue .row:not(.current) .tool:last-of-type").right,
    };
  });
  // Opening either picker and dismissing it leaves its mode alone, including Off.
  const drops = [];
  for (const q of await page.$$(".modes .mode.wide")) {
    const label = await q.evaluate((b) => b.getAttribute("aria-label"));
    const pill = await q.evaluate((b) => b.getBoundingClientRect().left);
    await q.click();
    await page.waitForSelector(".popover.drop .popover-item");
    const at = await page.evaluate(() => {
      const row = document.querySelector(".modes");
      const r = row.getBoundingClientRect();
      const s = getComputedStyle(row);
      const m = document.querySelector(".popover.drop").getBoundingClientRect();
      return { left: m.left, right: m.right, rowLeft: r.left + parseFloat(s.paddingLeft), rowRight: r.right - parseFloat(s.paddingRight) };
    });
    drops.push({ pill, ...at });
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => !document.querySelector(".popover.drop"), { timeout: 5000 }).catch(() => {});
    expect(await q.evaluate((b) => b.getAttribute("aria-label")) === label, "dismissing the picker keeps " + label);
  }
  const modePositions = () => page.$$eval(".modes .mode", (buttons) => buttons.map((b) => {
    const r = b.getBoundingClientRect();
    return [r.left, r.width];
  }));
  const initialPositions = await modePositions();
  for (const name of ["autoMix", "autoFill"]) {
    const pill = `.modes .mode[data-setting=${name}]`;
    const on = await page.$eval(pill, (b) => b.getAttribute("aria-pressed") === "true");
    for (const enabled of [!on, on]) {
      await page.click(pill);
      await page.waitForSelector(".popover.drop .popover-item");
      if (name === "autoMix" && enabled) {
        const choices = await page.$$eval(".popover.drop .popover-item", (items) => items.map((item) => item.textContent.trim()));
        expect(choices.join() === "Off,DJ", "AutoMix offers only Off and DJ");
      }
      await (await page.$$(".popover.drop .popover-item"))[enabled ? 1 : 0].click();
      await page.waitForSelector(pill + `[aria-pressed='${enabled}']`, { timeout: 5000 });
      expect((await modePositions()).toString() === initialPositions.toString(), "changing " + name + " leaves the controls in place");
    }
  }
  await noPane();
  report.queue = { from, bars, line, heardHasNone, lines, title, before: before.length, after: after.length, pills, edges, drops };
  expect(from === "From Second Wind", "the queue says the album what plays next comes from");
  expect(bars.length === 1 && bars[0], "the playing bars are over the song heard's cover alone");
  expect(line === `${before[0].artist} — Second Wind`, "a row's second line is its artist, then its album");
  expect(heardHasNone, "the song heard has no Remove button");
  expect(lines.length > 0 && !lines.some((l) => ["Remove", "Move up", "Move down"].includes(l)), "a queue row's menu is the song's own");
  expect(pills.join() === "autoFill,autoMix,Shuffle,Repeat", "the queue's pills are autoplay, AutoMix, shuffle and repeat");
  expect(Math.abs(edges.pillsLeft - edges.cover) < 1 && Math.abs(edges.pillsRight - edges.buttons) < 1, "the pills run from where a row's cover starts to where its buttons end");
  expect(Math.abs(edges.ring - edges.buttons) < 1 && Math.abs(edges.addCenter - edges.repeatCenter) < 1, "the + ring ends at the row buttons and is centered over repeat");
  expect(drops.length === 2 && drops.every((d) => d.left >= d.rowLeft - 1 && d.right <= d.rowRight + 1), "a setting pill's choices stay inside the pills' row");
  expect(drops.some((d) => Math.abs(d.left - d.pill) < 1), "a setting pill's choices drop from its left edge where they fit");
  expect(drops.every((d) => Math.abs(d.left - d.pill) < 1 || Math.abs(d.right - d.rowRight) < 1), "elsewhere they end where the row does");
  expect(after.length === before.length - 1 && after.filter((s) => s.title === title).length === before.filter((s) => s.title === title).length - 1, "a row's Remove button takes its song out");

  // The pane can still be sliding out when its button turns off.
  await page.waitForSelector("#queue", { hidden: true });
  // Shuffle keeps history intact. Follow the playing song only while resting on it.
  await playAlbum(album("Long Album", "Nori E2E"), 4);
  await pane("queue");
  const shuffle = ".modes .mode[aria-label='Shuffle']";
  const playingTop = () => page.$eval("#queue .current", (row) => row.getBoundingClientRect().top);
  const history = () => page.$$eval("#queue .past .title", (titles) => titles.map((el) => el.textContent).join());
  const played = await history();
  expect(played.length > 0, "the album has history before shuffle");
  const top = await playingTop();
  for (const following of [true, false]) {
    if (!following) await page.$eval("#queue", (list) => new Promise((resolve) => {
      if (!list.scrollTop) throw new Error("expected History above the playing row");
      list.addEventListener("scrollend", () => resolve(), { once: true });
      list.scrollTop = 0;
    }));
    for (const on of [true, false]) {
      await page.click(shuffle);
      await page.waitForSelector(shuffle + `[aria-pressed='${on}']`, { timeout: 5000 });
      expect(await history() === played, "Shuffle keeps played songs in order");
      if (following) expect(Math.abs(await playingTop() - top) < 1, "Shuffle keeps the playing row in place");
      else expect(await page.$eval("#queue", (list) => list.scrollTop === 0), "Shuffle keeps the start of the list in view");
    }
  }
  // Wait for the earlier removal’s Undo button to uncover the last row.
  await page.waitForSelector("#side .undo", { hidden: true });
  // Hold a song still at either edge until it can reach a slot outside the original view.
  await page.setViewport({ width: 1280, height: 480 });
  await page.$eval("#queue .current", (row) => row.parentElement.scrollTop = row.offsetTop);
  const { queue, index } = await now();
  const original = queue.map((song) => song.id);
  const first = index + 1;
  for (const down of [true, false]) {
    const list = await (await page.$("#queue")).boundingBox();
    const source = down ? first : original.length - 1;
    const dest = down ? original.length - 1 : first;
    const row = await (await page.$(`#queue [data-at="${source}"]`)).boundingBox();
    const x = row.x + 24;
    await page.mouse.move(x, row.y + row.height / 2);
    await page.mouse.down();
    await page.mouse.move(x, list.y + (down ? list.height - 4 : 4), { steps: 8 });
    await page.waitForFunction((d) => {
      const queue = document.querySelector("#queue");
      const bounds = queue.getBoundingClientRect();
      // The slot itself moves aside for the held row. Its unshifted position marks the end.
      const slot = queue.querySelector(`[data-at="${d}"]`);
      const y = slot.offsetTop - queue.scrollTop;
      return y >= -1 && y + slot.offsetHeight <= bounds.height + 1;
    }, { timeout: 5000 }, dest);
    expect((await (await page.$("#queue")).boundingBox()).y === list.y, "the current song shortcut keeps the queue edge in place");
    expect((await now()).queue[source].id === original[first], "the held song stays in its queue slot until release");
    await page.mouse.up();
    await page.waitForFunction(async (d, id) => (await window.now()).queue[d].id === id, { timeout: 5000 }, dest, original[first]);
    await page.waitForSelector("#queue .held", { hidden: true });
  }
  expect((await now()).queue.map((song) => song.id).join() === original.join(), "dragging back to the first upcoming slot restores the queue");
  await page.setViewport({ width: 1280, height: 800 });

  await noPane();
  await page.click(".song button.art");
  await page.waitForSelector("#full .panel-tabs [data-pane=queue]");
  await page.click("#full .panel-tabs [data-pane=queue]");
  await page.waitForSelector("#full .side.queue .mode.wide");
  const aligned = await page.evaluate(() => {
    const box = (sel) => document.querySelector("#full " + sel).getBoundingClientRect();
    const mode = box(".mode.wide");
    return mode.width <= 128 && mode.left === box(".panel-tabs .tab .icon").left && mode.left === box(".row .art").left;
  });
  expect(aligned, "the full player lines up compact queue controls with the tabs and covers");
  for (const action of ["Play", "Pause"]) {
    await page.click("#full .transport .main");
    await page.waitForSelector(`#full .transport .main[aria-label="${action}"]`);
    const fits = await page.evaluate(async () => {
      const art = document.querySelector("#full .left .art");
      await Promise.all(art.getAnimations().map((a) => a.finished));
      const seek = document.querySelector("#full .left .seek").getBoundingClientRect();
      const box = art.getBoundingClientRect();
      return box.left === seek.left && box.right === seek.right;
    });
    expect(fits, `the cover keeps the seek bar's edges with ${action} showing`);
  }
  await page.click("#full .close");
  await page.waitForSelector("#full", { hidden: true });
}

if (!only || only.includes("menus")) {
  // A right click on an item opens its menu wherever it is drawn: a card in a grid, an album page's own cover
  // and title, a link naming an artist.
  const opened = async (sel) => {
    await page.click(sel, { button: "right" });
    await page.waitForSelector(".popover.drop .head .title", { timeout: 5000 }).catch(() => {});
    const m = await page.$eval(".popover.drop", (p) => ({ title: p.querySelector(".head .title")?.textContent ?? "", lines: [...p.querySelectorAll(".popover-item")].map((b) => b.textContent.trim()) })).catch(() => null);
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => !document.querySelector(".popover.drop"), { timeout: 5000 }).catch(() => {});
    return m;
  };
  await hash("#/albums/alphabeticalByName", "albums");
  const card = await page.$eval(".grid .card .title", (e) => e.textContent);
  const grid = await opened(".grid .card");
  await hash(`#/album/${album("Second Wind", "Alpha Waves")}`, "album");
  const cover = await opened(".hero .art");
  const title = await opened(".hero h1");
  const artist = await opened(".hero .by a");
  report.menus = { card, grid, cover, title, artist };
  for (const [what, m, want] of [["a grid's card", grid, card], ["an album page's cover", cover, "Second Wind"], ["an album page's title", title, "Second Wind"], ["an artist's link", artist, "Alpha Waves"]])
    expect(m?.title === want && m.lines.includes("Play next"), `${what} opens its menu on a right click`);
}

if (!only || only.includes("topmark")) {
  // The profile in use's mark at the top bar's end opens the profiles: the one in use checked, then adding
  // and managing them; Manage opens Settings' profiles.
  await hash("#/home", "home");
  const mark = await page.$eval("#profile-mark .mark", (e) => e.dataset.icon);
  await page.click("#profile-mark");
  await page.waitForSelector(".popover .popover-item");
  const lines = await page.$$eval(".popover .popover-item", (b) => b.map((x) => ({ text: x.textContent.trim(), mark: !!x.querySelector(".mark"), on: !!x.querySelector(".in-use") })));
  const manage = (await page.$$(".popover .popover-item")).at(-1);
  await manage.click();
  await page.waitForFunction(() => window.nori.page === "settings" && location.hash.includes("Servers"), { timeout: 10000 });
  report.topmark = { mark, lines };
  const { list } = await ask("profiles");
  expect(!!mark && lines.filter((l) => l.mark).length === list.filter((p) => p.listed && !p.unavailable).length, "the top bar lists available libraries");
  expect(lines.filter((l) => l.on).length === 1, "the profile in use is the one marked");
  expect(lines.at(-1).text === "Manage profiles", "the profiles end with Manage profiles");
}

if (!only || only.includes("storage")) {
  // Data and storage: the streaming quality, what this browser keeps and clearing the lyrics found online.
  await hash("#/settings/Data", "settings");
  await page.waitForSelector("[data-row=stored]");
  const has = await page.evaluate(() => ({
    quality: !!document.querySelector("[data-setting=wifi]"),
    parts: document.querySelectorAll("[data-row=stored] .part").length,
    clear: !!document.querySelector("[data-action=ClearLyrics]"),
  }));
  report.storage = has;
  expect(has.quality && has.parts === 2 && has.clear, "Data and storage has the quality, what is kept and Clear");
}

if (!only || only.includes("about")) {
  // About: the version, what it runs on and its license, its tab after Plugins; its licenses page lists the
  // core's, the web's and the data's credits, and a credit shows its license's text.
  await hash("#/settings/About", "settings");
  await page.waitForSelector("[data-row=version]");
  const about = await page.evaluate(() => ({
    tabs: [...document.querySelectorAll(".framed .tabs .tab")].map((t) => t.dataset.page),
    version: document.querySelector("[data-row=version] .words > span").textContent,
    groups: document.querySelectorAll(".column .group").length,
  }));
  await page.click("[data-link=licenses]");
  await page.waitForSelector("[data-credits=web] .group-row", { timeout: 10000 });
  const credits = await page.$$eval("[data-credits]", (g) => g.map((x) => [x.dataset.credits, x.querySelectorAll(".group-row").length]));
  await page.click("[data-credits=web] .group-row");
  await page.waitForFunction(() => document.querySelector("#licence pre")?.textContent.length > 200, { timeout: 10000 }).catch(() => {});
  const text = await page.$eval("#licence pre", (e) => e.textContent).catch(() => "");
  await page.keyboard.press("Escape");
  report.about = { ...about, credits, text: text.slice(0, 40) };
  expect(/^nori \d+\.\d+\.\d+/.test(about.version) && about.groups === 3, "About has the version, what it runs on and its license");
  // A build with the Support page's service (NORI_SUPPORT_URL) ends with Support.
  const last = about.tabs.filter((t) => t !== "Support").slice(-2).join();
  expect(last === "Plugins,About", "About is the last tab but Support, after Plugins");
  expect(credits.map(([g]) => g).join() === "core,web,data" && credits.every(([, n]) => n > 0), "the licenses list the core's, the web's and the data's credits");
  expect(text.includes("Permission is hereby granted"), "a credit shows its license's text");
}

if (!only || only.includes("sound")) {
  await hash("#/settings/Sound", "settings");
  const advanced = ".advanced > button[aria-expanded]";
  const boost = "[data-setting=volumeBoostDb]";
  await page.waitForSelector(advanced);
  expect(!!(await page.$("button.under[data-setting=loudnessLevel]")) && !(await page.$(boost)), "Sound nests target loudness and starts with Advanced closed");
  await page.click(advanced);
  await page.waitForSelector("button[data-setting=compressor]");
  expect(await page.$eval(boost, (row) => {
    const slider = row.querySelector("input").getBoundingClientRect();
    return slider.left === row.querySelector(".words").getBoundingClientRect().left && slider.right === row.querySelector(".value").getBoundingClientRect().right;
  }), "the volume boost slider aligns with its label and value");
  await page.click(advanced);
  await page.waitForSelector(boost, { hidden: true });

  // A result inside the closed group reveals it, including when searching from a different page.
  await hash("#/settings/Playing", "settings");
  await page.type(".page-head .find input", "Compressor");
  await page.waitForFunction(() => document.querySelector("[data-result=Sound] .sub")?.textContent === "Compressor");
  await page.click("[data-result=Sound]");
  await page.waitForSelector(boost, { visible: true });
  expect(await page.$eval(advanced, (b) => b.ariaExpanded === "true"), "finding the compressor opens Advanced");
}

if (!only || only.includes("language")) {
  // The language picked is the one the page speaks, and the core's plural rule comes with it: Polish
  // counts 22 as "few" and 112 as "many". System follows the browser's language again.
  await hash("#/settings/Look", "settings");
  await page.waitForSelector("[data-setting=language]");
  await page.click("[data-setting=language]");
  await pickInMenu("Polski");
  const polish = await page.waitForFunction(() => document.documentElement.lang === "pl", { timeout: 10000 }).then(() => true, () => false);
  const spoken = await ask("language", "en-US");
  await page.waitForFunction(() => document.querySelector(".tab[data-page=Look]")?.textContent === "Wygląd", { timeout: 10000 });
  const find = ".page-head .find input";
  const left = await page.$eval(find, (el) => el.getBoundingClientRect().left);
  await page.type(find, "Odtwarzanie");
  await page.waitForSelector("[data-result=Playing]", { timeout: 10000 });
  expect(await page.$eval(find, (el, x) => Math.abs(el.getBoundingClientRect().left - x) <= 1, left), "searching settings leaves the field in place");
  await page.keyboard.press("Escape");
  await page.waitForSelector("[data-setting=language]");
  await page.type(find, "Balans");
  await page.waitForSelector("[data-result=Sound][href*='equalizer']", { timeout: 10000 });
  expect(await page.$eval("[data-result=Sound]", (e) => e.innerText.includes("Balans")), "translated EQ controls link to the editor");
  await page.keyboard.press("Escape");
  await page.waitForSelector("[data-setting=language]");
  for (const word of ["EQ", "Equalizer"]) {
    await page.type(find, word);
    await page.waitForFunction(() => document.querySelector("[data-result=Sound] .words")?.innerText.startsWith("EQ"), { timeout: 10000 });
    await page.keyboard.press("Escape");
    await page.waitForSelector("[data-setting=language]");
  }
  await page.click(".rail .tab[data-page=Devices]");
  await page.waitForSelector("[data-setting=remoteControl]");
  expect(await page.$eval("[data-setting=remoteControl] .words", (e) => e.innerText.trim() === "Zdalne sterowanie i sesje Jam"), "the Polish setting explains what it controls");
  await page.click(".rail .tab[data-page=Sound]");
  await page.waitForSelector("[data-link=equalizer]");
  expect(await page.$eval("[data-link=equalizer] .words", (e) => e.innerText.trim() === "EQ" && !e.closest(".page").innerText.includes("EQUALIZER")), "Polish Sound shows EQ without an English heading");
  expect(await page.$eval("[data-link=equalizer] .value", (e) => ["Włączone", "Wyłączone"].includes(e.innerText.trim())), "Polish Sound shows the equalizer status in Polish");
  await page.click(".rail .tab[data-page=Playing]");
  await page.waitForSelector("[data-setting=crossfadeSec]:enabled");
  await page.click("[data-setting=crossfadeSec]");
  await page.waitForSelector("dialog.menu .menu-item, .popover .popover-item");
  expect(await page.$$eval("dialog.menu .menu-item, .popover .popover-item", (items) => items.some((e) => /^\d+ s$/.test(e.innerText.trim()))), "crossfade choices are durations in seconds");
  await page.keyboard.press("Escape");
  await page.click(".rail .tab[data-page=Look]");
  await page.waitForSelector("[data-setting=language]");
  await page.click("[data-setting=language]");
  await pickInMenu("Systemowy");
  const back = await page.waitForFunction(() => document.documentElement.lang === "en", { timeout: 10000 }).then(() => true, () => false);
  report.language = { polish, tag: spoken.tag, plurals: [1, 22, 112].map((n) => spoken.plurals[n]), back };
  expect(polish && spoken.tag === "pl" && report.language.plurals.join() === "one,few,many", "Polish picked is spoken, with the core's plural rule");
  expect(back, "System follows the browser's language again");
}

if (!only || only.includes("eq")) {
  // The equalizer's headphones (the AutoEQ list, fetched when asked) and sound profiles: one saved under a
  // name is listed, and removed is gone.
  // The equalizer reads no library page: it is drawn once its part is.
  await page.evaluate(() => (location.hash = "#/equalizer"));
  await page.waitForSelector("#open-headphones");
  const viewport = page.viewport();
  await page.setViewport({ width: 390, height: 844 });
  await page.waitForSelector(".plate .layouts .chip");
  const edges = await page.evaluate(() =>
    [".eq-modes", ".layouts"].map((line) => {
      const range = document.createRange();
      range.selectNodeContents(document.querySelector(`.plate ${line} .chip`));
      return range.getBoundingClientRect().left;
    }),
  );
  expect(Math.abs(edges[0] - edges[1]) <= 1, "the mode and band labels start together in the narrow equalizer");
  await page.setViewport(viewport);
  const openProfiles = async () => {
    await page.click("#open-profiles");
    await page.waitForSelector("#sound-profiles .save-as");
  };
  const dismissPicker = async () => {
    await page.keyboard.press("Escape");
    await page.waitForSelector("dialog.picker", { hidden: true });
  };
  await openProfiles();
  expect(!(await page.$("#sound-profiles input")), "the profile picker offers saved sounds before asking for a name");
  const longName = "Check sound" + "StudioReference".repeat(4);
  await page.click("#sound-profiles .save-as");
  await page.type("#sound-profiles .save .field", longName);
  await page.click("#sound-profiles .save .chip");
  const listed = (on) => page.waitForFunction((o) => [...document.querySelectorAll("#sound-profiles .profile .line")].some((x) => x.textContent.includes("Check sound")) === o, { timeout: 10000 }, on);
  await listed(true);
  // Saving under an already-taken name asks before replacing, and keeps one profile.
  await page.click("#sound-profiles .save-as");
  await page.type("#sound-profiles .save .field", longName);
  await page.click("#sound-profiles .save .chip");
  await page.waitForSelector("#confirm-yes");
  await page.click("#confirm-yes");
  await page.waitForSelector("#confirm", { hidden: true });
  await page.waitForSelector("#sound-profiles .save-as");
  const saved = await page.$$eval("#sound-profiles .profile .line", (b) => b.map((x) => x.textContent.trim()));
  const replaced = saved.filter((x) => x.includes("Check sound")).length;
  const at = saved.findIndex((x) => x.includes("Check sound"));
  const remove = (await page.$$("#sound-profiles .profile .glyph"))[at];
  await remove.click();
  await page.waitForSelector("#confirm-yes");
  expect(await page.$eval("#confirm h2", (h) => h.scrollWidth <= h.clientWidth), "the full sound name fits in the delete confirmation");
  await page.keyboard.press("Escape");
  await page.waitForSelector("#confirm", { hidden: true });
  await listed(true);
  await remove.click();
  await page.waitForSelector("#confirm-yes");
  await page.click("#confirm-yes");
  await listed(false);
  await dismissPicker();
  const curve = () => page.$eval(".curve path.line", (p) => p.getAttribute("d"));
  const curveBefore = await curve();
  await page.click("#open-headphones");
  await page.waitForSelector("#headphones");
  const headphones = await page.$eval("#headphones", (e) => ({ download: !!e.querySelector(".chip"), search: !!e.querySelector("input[type=search]") }));
  await dismissPicker();
  const untouched = (await curve()) === curveBefore;
  const focused = await page.evaluate(() => document.activeElement?.id);
  // Pasting text with no filters keeps the dialog open with the text kept.
  await page.click("#open-paste");
  await page.waitForSelector("#eq-paste textarea");
  await page.type("#eq-paste textarea", "no filters here");
  await page.click("#eq-paste .end button:last-child");
  await page.waitForSelector("#eq-paste .wrong", { timeout: 10000 });
  const pasteKept = await page.$eval("#eq-paste textarea", (t) => t.value);
  await page.keyboard.press("Escape");
  await page.waitForFunction(() => !document.querySelector("#eq-paste"), { timeout: 10000 });
  const pasteFocused = await page.evaluate(() => document.activeElement?.id);
  // The headphones clicked are the ones applied, though the field changed after their row was drawn and
  // its hits for the new words are not in yet. The sound before is kept as a profile, used again after.
  await page.click("#open-headphones");
  await page.waitForSelector("#headphones");
  // Keep the worker's real index, search and preset reader. Only the two AutoEQ files
  // come from the fixture, including the fallback when the graphic curve is absent.
  let restoreFetch;
  if (headphones.download) {
    for (const worker of page.workers()) {
      if (!(await worker.evaluate(() => self.name === "player" || self.name === "core"))) continue;
      restoreFetch = await worker.evaluateHandle(() => {
        const fetch = self.fetch;
        const results = "https://raw.githubusercontent.com/jaakkopasanen/AutoEq/master/results/";
        self.fetch = async function (req, ...rest) {
          if (!(req instanceof Request) || !req.url.startsWith(results)) return fetch.call(this, req, ...rest);
          const path = decodeURIComponent(req.url.slice(results.length));
          if (path === "INDEX.md") return new Response("- [Other](./Fixture/over-ear/Other) by Fixture on Test\n- [HD 600](./Fixture/over-ear/HD%20600) by Fixture on Test\n");
          if (path === "Fixture/over-ear/HD 600/HD 600 ParametricEQ.txt") return new Response("Preamp: -4 dB\nFilter 1: ON PK Fc 750 Hz Gain 4.0 dB Q 1.00");
          return new Response(null, { status: 404 });
        };
        return () => { self.fetch = fetch; };
      });
      break;
    }
    if (!restoreFetch) throw new Error("AutoEQ needs the app worker");
    await page.click("#headphones .chip");
    await page.waitForSelector("#headphones input[type=search]", { timeout: 10000 });
  }
  await dismissPicker();
  await openProfiles();
  await page.click("#sound-profiles .save-as");
  await page.type("#sound-profiles .save .field", "Check before");
  await page.click("#sound-profiles .save .chip");
  await page.waitForFunction(() => [...document.querySelectorAll("#sound-profiles .profile .line")].some((x) => x.textContent.includes("Check before")), { timeout: 10000 });
  await dismissPicker();
  await page.click("#open-headphones");
  await page.waitForSelector("#headphones input[type=search]");
  await page.type("#headphones input[type=search]", "HD 6");
  await page.waitForSelector("#headphones .line", { timeout: 10000 });
  const clicked = await page.evaluate(() => {
    const field = document.querySelector("#headphones input[type=search]");
    field.value = "zzqxw";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    const row = document.querySelector("#headphones .line");
    row.click();
    return row.firstElementChild.textContent;
  });
  const said = await (await page.waitForFunction(() => document.querySelector("#headphones .note")?.textContent, { timeout: 10000 })).jsonValue();
  if (restoreFetch) {
    await restoreFetch.evaluate((restore) => restore());
    await restoreFetch.dispose();
  }
  await dismissPicker();
  // A pasted preset becomes the curve in the mode shown: the graphic equalizer fits its sliders to it.
  const curveApplied = await curve();
  await page.click("#open-paste");
  await page.waitForSelector("#eq-paste textarea");
  await page.type("#eq-paste textarea", "Preamp: -3.0 dB\nFilter 1: ON PK Fc 1000 Hz Gain 3.0 dB Q 1.00");
  await page.click("#eq-paste .end button:last-child");
  await page.waitForFunction(() => !document.querySelector("#eq-paste"), { timeout: 10000 });
  const pasted = { changed: (await curve()) !== curveApplied, mode: await page.$eval(".plate .eq-modes .chip.on", (b) => b.textContent.trim()) };
  await openProfiles();
  const before = (await page.$$eval("#sound-profiles .profile .line", (b) => b.map((x) => x.textContent.trim()))).findIndex((x) => x.includes("Check before"));
  await (await page.$$("#sound-profiles .profile .line"))[before].click();
  await page.waitForSelector("dialog.picker", { hidden: true });
  await openProfiles();
  await (await page.$$("#sound-profiles .profile .glyph"))[before].click();
  await page.waitForSelector("#confirm-yes");
  await page.click("#confirm-yes");
  await page.waitForFunction(() => ![...document.querySelectorAll("#sound-profiles .profile .line")].some((x) => x.textContent.includes("Check before")), { timeout: 10000 });
  await dismissPicker();
  report.eq = { saved, replaced, headphones, untouched, focused, pasteKept, pasteFocused, pasted, clicked, said };
  expect(at >= 0 && replaced === 1, "a sound saved under a name asks before replacing, keeps one, and is removed");
  expect(headphones.download || headphones.search, "the headphones part offers the AutoEQ list or its search");
  expect(untouched && focused === "open-headphones", "closing the headphones dialog leaves the sound unchanged and returns focus");
  expect(pasteKept === "no filters here" && pasteFocused === "open-paste" && pasted.changed && pasted.mode === "Graphic", "pasting keeps invalid text, returns focus on close, and fits a valid preset to the graphic sliders");
  expect((!headphones.download || clicked === "HD 600") && curveApplied !== curveBefore && said.includes(clicked) && !said.includes("Couldn’t"), "the headphones clicked are applied, though the field changed after their row was drawn");
}

if (!only || only.includes("albumfind")) {
  const originalViewport = page.viewport();
  await page.setViewport({ width: 390, height: 844 });
  await hash("#/folders", "folders");
  await page.waitForSelector(".page-head .find-button");
  expect(!(await page.$(".page .find input")), "narrow Library starts with a Find button");
  await page.click(".find-button");
  await page.waitForSelector(".find input:focus");
  await page.keyboard.type("missing folder");
  await page.keyboard.press("Escape");
  await page.waitForSelector(".find-button:focus");
  await page.setViewport(originalViewport);
  await page.waitForSelector(".page-head .find input");
  expect(await page.$eval(".page-head .find input", (input) => !input.value), "closing Find clears the filter across widths");

  // Resizing an already open tab must not strand the active label beyond the right edge.
  await page.setViewport({ width: 320, height: 720 });
  await page.waitForFunction(() => {
    const end = document.querySelector('.library-chips [aria-selected="true"]')?.getBoundingClientRect().right;
    return end && end <= innerWidth;
  });
  // A normal mouse can travel in both directions without changing the selected section.
  const tabsBox = await page.$eval(".library-chips", (strip) => {
    const rect = strip.getBoundingClientRect();
    return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
  });
  await page.mouse.move(tabsBox.x, tabsBox.y);
  await page.mouse.wheel({ deltaY: -1200 });
  await page.waitForFunction(() => document.querySelector(".library-chips")?.scrollLeft === 0);
  await page.mouse.wheel({ deltaY: 1200 });
  await page.waitForFunction(() => {
    const strip = document.querySelector(".library-chips");
    return strip && strip.scrollLeft > 0 && strip.scrollLeft + strip.clientWidth >= strip.scrollWidth - 1;
  });
  expect(await page.$('.library-chips [data-section="Folders"][aria-selected="true"]'), "wheeling across the tabs keeps Folders selected");
  await page.setViewport(originalViewport);
  await page.waitForSelector(".page-head .find input");
  const centers = await page.$$eval(".page-head h1, .page-head .places, .page-head .find", (items) =>
    items.map((item) => { const r = item.getBoundingClientRect(); return r.top + r.height / 2; }));
  expect(Math.max(...centers) - Math.min(...centers) <= 1, "the wide Library title, shortcuts and Find share one line");

  // The Albums page's field keeps the albums whose name or artist has what is typed, as it is typed.
  await hash("#/albums/alphabeticalByName", "albums");
  await page.waitForSelector(".grid .card");
  const all = await page.$$eval(".grid .card", (c) => c.length);
  const want = albums.filter((a) => /second w/i.test(a.name) || /second w/i.test(a.artist)).length;
  await page.type(".page-head .find input", "second w");
  // Typed a key at a time: until the cards are the whole words', not an answer to the first letters.
  await page.waitForFunction((n) => { const c = [...document.querySelectorAll(".grid .card")]; return c.length === n && c.every((x) => /second w/i.test(x.textContent)); }, { timeout: 10000 }, want).catch(() => {});
  const kept = await page.$$eval(".grid .card", (c) => c.map((x) => x.textContent));
  report.albumfind = { all, kept: kept.length };
  expect(kept.length === want && kept.every((t) => /second w/i.test(t)), "the Albums field keeps the albums that have what is typed");
}

if (!only || only.includes("row")) {
  // A Home row in full opens on what its shelf shows, in its order, then goes on past it.
  await hash("#/home", "home");
  await page.waitForSelector("section.shelf[data-row]:not([data-row=ForYou]) .card");
  const name = await page.$eval("section.shelf[data-row]:not([data-row=ForYou])", (e) => e.dataset.row);
  const shelf = await page.$$eval(`[data-row=${name}] .card`, (c) => c.map((x) => x.getAttribute("href")));
  await hash(`#/row/${name}`, "row");
  await page.waitForFunction((n) => document.querySelectorAll(".card").length >= n, { timeout: 10000 }, shelf.length);
  const full = await page.$$eval(".card", (c) => c.map((x) => x.getAttribute("href")));
  report.row = { name, shelf: shelf.length, full: full.length };
  expect(shelf.length > 0 && full.slice(0, shelf.length).join() === shelf.join(), "a row in full opens on its shelf's albums, in order");
}

if (!only || only.includes("topsongs")) {
  // Home's "Most played songs", as the desktop's: the offline index's songs in columns of rows, a click
  // playing the row from it; its title opens the row whole, as a list.
  await hash("#/home", "home");
  const shelf = await page.waitForSelector("[data-row=TopSongs] .column li", { timeout: 30000 }).then(() => true, () => false);
  const shown = await page.$$eval("[data-row=TopSongs] .column li .title", (t) => t.map((x) => x.textContent));
  await hash("#/row/TopSongs", "row");
  await page.waitForSelector("#main .songs li", { timeout: 30000 }).catch(() => {});
  const full = await page.$$eval("#main .songs li .title", (t) => t.map((x) => x.textContent));
  report.topsongs = { shown: shown.length, full: full.length };
  expect(shelf && shown.length > 0, "Home shows the most played songs");
  expect(full.length >= shown.length && full.slice(0, shown.length).join() === shown.join(), "the most played songs in full open on the shelf's songs, in order");
}

if (!only || only.includes("back")) {
  // Back takes one step: out of Now Playing to the page under it, then to the page before.
  await hash("#/albums/alphabeticalByName", "albums");
  const id = album("Second Wind", "Alpha Waves");
  await playAlbum(id);
  await page.click(".song button.art");
  await page.waitForSelector("#full", { timeout: 10000 }).catch(() => {});
  const opened = !!(await page.$("#full"));
  await page.goBack();
  await page.waitForFunction(() => !document.querySelector("#full"), { timeout: 5000 }).catch(() => {});
  const first = { full: !!(await page.$("#full")), hash: await page.evaluate(() => location.hash) };
  await page.goBack();
  await page.waitForFunction(() => location.hash.startsWith("#/albums"), { timeout: 5000 }).catch(() => {});
  const second = await page.evaluate(() => location.hash);
  report.back = { opened, first, second };
  expect(opened && !first.full && first.hash === `#/album/${id}`, "Back from Now Playing closes it and stays on the page under it");
  expect(second.startsWith("#/albums"), "the next Back returns to the page before");
}

if (!only || only.includes("keys")) {
  // The keys, as the desktop's (shortcuts.svelte.ts): sections by number and [ ], j and the arrows moving the
  // focus among a page's items, Back finding the page scrolled and focused as it was left, Enter on an artist
  // leading to its albums and ← back, m opening a menu the arrows walk, ? listing the keys, / the search.
  const key = async (k) => {
    await page.keyboard.press(k);
    await new Promise((r) => setTimeout(r, 150));
  };
  const at = () => page.evaluate(() => location.hash);
  const focusedItem = () => page.evaluate(() => {
    const a = document.activeElement;
    const r = a?.getBoundingClientRect();
    return a && a !== document.body ? { cls: a.className, title: a.dataset?.title ?? a.textContent.trim().slice(0, 40), left: Math.round(r.left), top: Math.round(r.top) } : null;
  });
  // A short window, so the albums scroll.
  await page.setViewport({ width: 1280, height: 520 });
  await hash("#/home", "home");
  await page.evaluate(() => document.activeElement?.blur());
  await key("3");
  await page.waitForFunction(() => location.hash.startsWith("#/albums"), { timeout: 5000 }).catch(() => {});
  const three = await at();
  await key("]");
  await page.waitForFunction(() => location.hash.startsWith("#/artists"), { timeout: 5000 }).catch(() => {});
  const next = await at();
  await key("[");
  await page.waitForFunction(() => location.hash.startsWith("#/albums"), { timeout: 5000 }).catch(() => {});
  const before = await at();
  expect(three.startsWith("#/albums") && next.startsWith("#/artists") && before.startsWith("#/albums"), `3 opens Albums, ] the next section, [ the one before (${three}, ${next}, ${before})`);

  await page.waitForSelector(".grid .card");
  await key("j");
  const first = await focusedItem();
  await key("ArrowRight");
  const right = await focusedItem();
  await key("ArrowDown");
  const down = await focusedItem();
  expect(first?.cls.includes("card") && right && right.left > first.left && right.top === first.top && down && down.top > right.top, `j chooses the first album, → the next along, ↓ the one below (${JSON.stringify([first, right, down])})`);

  // Away and Back: scrolled and focused as it was left.
  await page.evaluate(() => (document.getElementById("main").scrollTop = 0));
  const cards = await page.$$(".grid .card");
  const target = cards[cards.length - 1];
  await target.evaluate((c) => c.scrollIntoView({ block: "center" }));
  await new Promise((r) => setTimeout(r, 500));
  const left = await page.evaluate(() => document.getElementById("main").scrollTop);
  await target.focus();
  await key("Enter");
  await page.waitForFunction(() => location.hash.startsWith("#/album/"), { timeout: 10000 }).catch(() => {});
  const opened = await at();
  await page.goBack();
  await page.waitForFunction((y) => location.hash.startsWith("#/albums") && Math.abs(document.getElementById("main").scrollTop - y) < 2 && document.activeElement?.classList.contains("card"), { timeout: 5000 }, left).catch(() => {});
  const back = await page.evaluate(() => ({ scroll: document.getElementById("main").scrollTop, focused: document.activeElement?.dataset?.title ?? null }));
  const title = await target.evaluate((c) => c.dataset.title);
  expect(opened.startsWith("#/album/") && left > 100 && Math.abs(back.scroll - left) < 2 && back.focused === title, `Back finds Albums scrolled and focused as it was left (${left} → ${JSON.stringify(back)}, ${title})`);

  // m: the album's menu, its lines walked by the arrows; Escape gives the album the focus again.
  await key("m");
  await page.waitForSelector(".popover", { timeout: 5000 }).catch(() => {});
  const line1 = await page.evaluate(() => document.activeElement?.textContent.trim());
  await key("ArrowDown");
  const line2 = await page.evaluate(() => document.activeElement?.textContent.trim());
  await key("Escape");
  await new Promise((r) => setTimeout(r, 200));
  const afterMenu = await focusedItem();
  expect(line1 && line2 && line1 !== line2 && afterMenu?.title === title, `m opens the menu, ↓ walks it, Escape returns to the album (${line1} → ${line2}, ${afterMenu?.title})`);

  // Enter on an artist shows its albums beside and leads the keys there; ← returns to the artist.
  await hash("#/artists", "artists");
  await page.waitForSelector(".names .name");
  await key("j");
  await key("ArrowDown");
  const artist = await focusedItem();
  await key("Enter");
  await page.waitForFunction(() => document.activeElement?.closest("[data-key-pane=beside]"), { timeout: 5000 }).catch(() => {});
  const led = await focusedItem();
  const inBeside = await page.evaluate(() => !!document.activeElement?.closest("[data-key-pane=beside]"));
  await key("ArrowLeft");
  const returned = await focusedItem();
  expect(artist && inBeside && led?.cls.includes("card") && returned?.title === artist.title, `Enter on an artist leads to its albums, ← back to it (${JSON.stringify([artist?.title, led?.title, returned?.title])})`);

  // a on an album's song: in the queue (playing already, so the player has loaded).
  await page.setViewport({ width: 1280, height: 800 });
  await playAlbum(album("Second Wind", "Alpha Waves"));
  await page.waitForSelector(".songs li .play");
  await page.evaluate(() => document.activeElement?.blur());
  const queued = (await now())?.queue?.length ?? 0;
  await key("j");
  await key("a");
  await page.waitForFunction((n) => window.now().then((x) => (x?.queue?.length ?? 0) > n), { timeout: 10000, polling: 200 }, queued).catch(() => {});
  const queuedAfter = (await now())?.queue?.length ?? 0;
  expect(queuedAfter > queued, `a on a song adds it to the queue (${queued} → ${queuedAfter})`);

  // ? lists the keys; Escape closes them. / gives the search field the keys.
  await page.evaluate(() => document.activeElement?.blur());
  await key("?");
  const sheet = await page.$eval("#keys", (d) => d.open && d.querySelectorAll("dt").length).catch(() => 0);
  await key("Escape");
  const shut = !(await page.$("#keys"));
  await key("/");
  const searching = await page.evaluate(() => document.activeElement?.getAttribute("type") === "search");
  await page.evaluate(() => document.activeElement?.blur());
  report.keys = { three, next, before, first, right, down, left, back, menu: [line1, line2], artist: [artist?.title, led?.title, returned?.title], queued: [queued, queuedAfter], sheet, shut, searching };
  expect(sheet > 10 && shut, "? lists the keys and Escape closes them");
  expect(searching, "/ gives the search field the keys");
}

if (!only || only.includes("stall")) {
  // A song whose server never answers fails after the engine's wait, and its request is called off, so
  // the browser's few connections to the server don't fill with songs no one reads.
  let player;
  for (const w of page.workers()) if (await w.evaluate(() => self.name === "player")) player = w;
  await player.evaluate(() => {
    const own = self.fetch;
    Object.assign(self, { stalled: { asked: 0, calledOff: 0 }, unstall: () => (self.fetch = own) });
    self.fetch = function (req, ...rest) {
      if (!(req instanceof Request) || !req.url.includes("/rest/stream")) return own.call(this, req, ...rest);
      self.stalled.asked++;
      return new Promise((_, fail) => req.signal.addEventListener("abort", () => (self.stalled.calledOff++, fail(new DOMException("called off", "AbortError")))));
    };
  });
  await hash(`#/album/${album("Second Wind", "Gamma Ray Trio")}`, "album");
  await (await page.$$(".songs li .play"))[0].click();
  // A worker has no waitForFunction: asked every half second, for a minute at most.
  let calledOff = false;
  for (const end = Date.now() + 60000; !calledOff && Date.now() < end; ) {
    calledOff = await player.evaluate(() => self.stalled.calledOff > 0);
    if (!calledOff) await new Promise((r) => setTimeout(r, 500));
  }
  const stalled = await player.evaluate(() => (self.unstall(), self.stalled));
  await ask("pause");
  report.stall = stalled;
  expect(stalled.asked > 0 && calledOff, "a song whose server never answers has its request called off once the wait for it ends");
}

if (!only || only.includes("instant")) {
  // Pause, play, seek and next act on what is heard at once, on the sound card's clock: pause is silent
  // within 50 ms and play sounds again as soon, a seek and a skip are heard from their place, and the
  // place runs on with the music across a pause (none of it lost or played twice).
  await playAlbum(album("Second Wind", "Alpha Waves"));
  await heardFor(3, (await facts()).heard);
  const press = (sel) => page.evaluate((s) => {
    const t = window.nori.audioTime;
    document.querySelector(s).click();
    return t;
  }, sel);
  const settle = (ms) => new Promise((r) => setTimeout(r, ms));
  // The place less the music heard, ms: the same as long as the place follows the music.
  const offset = async () => {
    const all = [];
    for (let i = 0; i < 5; i++) {
      const [n, f] = await page.evaluate(async () => [(await window.now()).positionMs, (await window.nori.heard()).seconds]);
      all.push(n - f * 1000);
      await settle(120);
    }
    return all.sort((a, b) => a - b)[2];
  };
  const ms = (s) => Math.round(s * 1000);
  // The seek bar and its times as shown, and the core's place.
  const shown = async (after = 0) => (await page.waitForFunction(async (after) => {
    const n = await window.now();
    // Read a moving label away from the second at which the CSS transform rounds over.
    if (after && (n.positionMs < after || Math.abs(n.positionMs % 1000 - 500) > 150)) return false;
    const run = document.querySelector("#bar .run");
    const bar = Math.round((1 + new DOMMatrix(getComputedStyle(run).transform).m41 / run.getBoundingClientRect().width) * n.song.duration * 1000);
    return { bar, core: n.positionMs, at: document.querySelector("#bar .seek .time:first-child").textContent, left: document.querySelector("#bar .seek .time:last-child").textContent, durationMs: n.song.duration * 1000 };
  }, { timeout: 10000, polling: 50 }, after)).jsonValue();
  const clock = (x) => `${Math.floor(x / 60000)}:${String(Math.floor(x / 1000) % 60).padStart(2, "0")}`;
  const s0 = await shown();
  const s1 = await shown(s0.core + 2000);
  const bar = { movedMs: s1.bar - s0.bar, coreMovedMs: s1.core - s0.core, offCoreMs: s1.bar - s1.core, at: [s0.at, s1.at], left: [s0.left, s1.left] };
  expect(Math.abs(bar.movedMs - bar.coreMovedMs) < 250 && Math.abs(bar.offCoreMs) < 250 && s1.at === clock(s1.core) && s1.left === `-${clock(s1.durationMs - s1.core)}` && s1.left !== s0.left, "while playing the seek bar and its times move with the core's place");
  const before = await offset();
  const paused = await press("#bar [aria-label=Pause]");
  await settle(800);
  const p0 = (await facts()).heard;
  const held0 = (await now()).positionMs;
  const b0 = await shown();
  await settle(500);
  const held1 = (await now()).positionMs;
  const b1 = await shown();
  bar.pausedMovedMs = b1.bar - b0.bar;
  bar.pausedOffCoreMs = b1.bar - b1.core;
  expect(b1.bar === b0.bar && b1.at === b0.at && Math.abs(bar.pausedOffCoreMs) < 250, "paused, the seek bar and its times stay at the core's place");
  const pauseMs = ms(p0.lastLoud - paused);
  const played = await press("#bar [aria-label=Play]");
  await page.waitForFunction(async (t) => ((await window.nori.heard?.())?.soundAt ?? 0) > t, { timeout: 5000, polling: 20 }, played).catch(() => {});
  const resumeMs = ms((await facts()).heard.soundAt - played);
  await heardFor(1.5, (await facts()).heard);
  const after = await offset();
  const seekTo = 20000;
  const sought = await page.evaluate((to) => {
    const t = window.nori.audioTime;
    const seek = document.querySelector("#bar .seek input");
    seek.value = String(to);
    seek.dispatchEvent(new Event("change", { bubbles: true }));
    return t;
  }, seekTo);
  await settle(150);
  const s2 = await shown();
  bar.afterSeekMs = s2.bar - seekTo;
  expect(Math.abs(bar.afterSeekMs) < 250, "after a seek the seek bar is at once at its place");
  await page.waitForFunction(async (t) => ((await window.nori.heard?.())?.freshAt ?? 0) > t, { timeout: 5000, polling: 20 }, sought).catch(() => {});
  const seekHeard = (await facts()).heard.freshAt;
  await settle(1000);
  const [landed, at] = await page.evaluate(async () => [(await window.now()).positionMs, window.nori.audioTime]);
  const seekPlaceMs = Math.round(landed - (seekTo + (at - seekHeard) * 1000));
  const skipped = await press("#bar [aria-label=Next]");
  await page.waitForFunction(async (t) => ((await window.nori.heard?.())?.freshAt ?? 0) > t, { timeout: 5000, polling: 20 }, skipped).catch(() => {});
  const nextMs = ms((await facts()).heard.freshAt - skipped);
  const index = (await now()).index;
  report.instant = { pauseMs, resumeMs, seekMs: ms(seekHeard - sought), nextMs, pausedMovedMs: held1 - held0, offsetMs: [Math.round(before), Math.round(after)], seekPlaceMs, index, seekBar: bar };
  expect(pauseMs >= 0 && pauseMs < FADE_MS + 50, "a pause is silent within its fade");
  expect(resumeMs >= 0 && resumeMs < 50, "play sounds again within 50 ms");
  expect(report.instant.seekMs >= 0 && report.instant.seekMs < FADE_MS + 100 && Math.abs(seekPlaceMs) < 100, "a seek is heard from its place within 100 ms of its fade");
  expect(nextMs >= 0 && nextMs < FADE_MS + 100 && index === 1, "next is heard within 100 ms of its fade");
  expect(held1 === held0 && Math.abs(after - before) < 40, "the place stays still while paused and follows the music across it");
}

/** The last song of one album and the first of another (an album's songs play gaplessly), listened to
 * through the transition from 16 s before the first one's end. With `measured`, the seek waits for the
 * plan out of the first song to be made from both songs' measurements (they are measured as they arrive). */
async function transition(name, settings, measured = false) {
  for (const [k, v] of settings) await ask("setting", k, v);
  const a = (await read({ kind: "album", id: album("First Light", "Alpha Waves") })).songs;
  const b = (await read({ kind: "album", id: album("Second Wind", "Beta Band") })).songs;
  const songs = [a[a.length - 1], b[0]];
  await page.evaluate((songs) => window.ask("play", window.pack(songs), 0, false, "", ""), songs);
  await page.waitForFunction(async (id) => (await window.now())?.song?.id === id, { timeout: 30000, polling: 250 }, songs[0].id);
  const t0 = Date.now();
  // The plan out of the first song; measured, one made from both songs' measurements.
  const unmeasured = measured ? ["Gapless", "EqualPowerFade"] : [];
  await page.waitForFunction(async (u) => {
    const t = (await window.now())?.transition;
    return t && !u.includes(t.kind);
  }, { timeout: 30000, polling: 250 }, unmeasured).catch(() => {});
  const first = await now();
  const plan = first.transition && { ...first.transition, afterMs: Date.now() - t0 };
  const sought = await page.evaluate(() => window.nori.audioTime);
  await ask("seek", first.song.duration * 1000 - 16000);
  // What a seek itself is silent for is the `instant` phase's.
  await page.waitForFunction(async (t) => ((await window.nori.heard?.())?.freshAt ?? 0) > t, { timeout: 5000, polling: 20 }, sought).catch(() => {});
  const before = (await facts()).heard;
  const seekHeard = before.seconds;
  // Listened to until the second song plays on its own: how long the two mixed, and when it took over.
  await page.waitForFunction(async () => {
    const s = (window.through ??= { mixedMs: 0, last: performance.now(), moved: false });
    const n = await window.now();
    const t = performance.now();
    if (n.mixing) s.mixedMs += t - s.last;
    s.last = t;
    if (n.index === 1 && !s.moved) [s.moved, s.movedHeard] = [true, (await window.nori.heard()).seconds];
    return s.moved && !n.mixing;
  }, { timeout: 30000, polling: 250 }).catch(() => {});
  const { mixedMs, moved, movedHeard } = await page.evaluate(() => window.through);
  await page.evaluate(() => (window.through = undefined));
  const mixed = mixedMs / 1000;
  const after = (await facts()).heard;
  const gaps = after.silences.filter(([at]) => at >= before.seconds);
  report[name] = { mixedS: mixed, moved, dry: after.dry - before.dry, silences: gaps, plan, beforeS: before.seconds, seekS: seekHeard, movedS: movedHeard };
  expect(mixed >= 2 && moved && after.dry === before.dry && gaps.length === 0, `a ${name} transition is heard, without a gap`);
  if (measured) expect(plan && !["Gapless", "EqualPowerFade"].includes(plan.kind), `the ${name} transition is planned from both songs' measurements`);
}

// AutoMix first: songs a crossfade just played are still held, and so not measured as they come again.
if (!only || only.includes("automix")) await transition("automix", [["crossfadeSec", "0"], ["autoMix", "DJ"]], true);
if (!only || only.includes("crossfade")) await transition("crossfade", [["autoMix", "OFF"], ["crossfadeSec", "6"]]);
await ask("setting", "autoMix", "OFF");

if (!only || only.includes("codecs")) {
  // Apple Lossless: no browser decodes it, so the Rust decoders are loaded beside the player module.
  await playAlbum(album("Lossless", "Nori Codecs"));
  const { heard: before, audioTime } = await facts();
  await heardFor(8, before);
  const [after, n] = [(await facts()).heard, await now()];
  report.codecs = { song: n.song?.title, index: n.index, state: n.state, heardS: Math.round(after.seconds - before.seconds), dry: after.dry - before.dry, peak: after.peak };
  // Peak spans all phases. This track itself must keep producing sound.
  expect(n.song?.title === "Lossless Song" && after.seconds - before.seconds > 7 && after.dry === before.dry && after.peak > 0.01 && after.lastLoud - audioTime > 7, "an Apple Lossless song plays");
}

/** The seek bar's run, 0 to 1, as the browser draws it now. */
const bar = (p = page) =>
  p.$eval("#bar .run", (e) => {
    const m = new DOMMatrix(getComputedStyle(e).transform);
    return 1 + m.m41 / e.getBoundingClientRect().width;
  });
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const stateIs = (s) => page.waitForFunction(async (x) => (await window.now()).state === x, { timeout: 10000, polling: 50 }, s);

if (!only || only.includes("seekbar")) {
  // The bar runs on by itself while the song plays, holds while it is paused, and no timer runs while
  // it holds or the page is hidden.
  await playAlbum(album("Second Wind", "Alpha Waves"));
  await heardFor(1, (await facts()).heard);
  const a0 = await bar();
  await wait(1500);
  const a1 = await bar();
  const playingTimers = (await facts()).clockTimers;
  await page.click("#bar [aria-label=Pause]");
  await stateIs("Paused");
  await wait(300);
  const p0 = await bar();
  await wait(1500);
  const p1 = await bar();
  const pausedTimers = (await facts()).clockTimers;
  const { positionMs, volume } = await now();
  await page.hover("#bar .seek .bar");
  await page.mouse.wheel({ deltaY: -100 });
  await page.waitForFunction(async (ms) => Math.abs((await window.now()).positionMs - ms) < 100, {}, positionMs + 5000);
  await page.hover("#bar .vol input");
  const direction = volume >= 0.5 ? 1 : -1;
  await page.mouse.wheel({ deltaY: direction * 120 });
  await page.waitForFunction(async (v) => Math.abs((await window.now()).volume - v) < 0.001, {}, volume - direction * 0.05);
  await ask("volume", volume);
  expect(Math.abs((await now()).positionMs - positionMs - 5000) < 100, "scrolling over volume leaves the new seek position alone");
  await page.click("#bar [aria-label=Play]");
  await stateIs("Playing");
  // Hidden: the times stop; seen again, they run on.
  await page.evaluate(() => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => true });
    document.dispatchEvent(new Event("visibilitychange"));
  });
  const hiddenTimers = (await facts()).clockTimers;
  await page.evaluate(() => {
    delete document.hidden;
    document.dispatchEvent(new Event("visibilitychange"));
  });
  await page.waitForFunction(() => window.nori.clockTimers > 0);
  const shownTimers = (await facts()).clockTimers;
  const length = (await now()).song.duration * 1000;
  report.seekbar = { playing: [a0, a1], paused: [p0, p1], expectedStep: 1500 / length, timers: { playing: playingTimers, paused: pausedTimers, hidden: hiddenTimers, shown: shownTimers } };
  expect(a1 - a0 > (0.5 * 1500) / length && a1 - a0 < (2 * 1500) / length, "the seek bar runs on while the song plays");
  expect(Math.abs(p1 - p0) < 1e-4, "the seek bar holds while the song is paused");
  expect(playingTimers > 0 && pausedTimers === 0 && hiddenTimers === 0 && shownTimers > 0, "no timer runs while paused or hidden");
}

if (!only || only.includes("edit")) {
  // Playlists made, filled, renamed, reordered, emptied and deleted, and hearts, through the pages' own
  // menus; what the server then holds is read back.
  const named = async (text) => {
    const field = "dialog.menu input:not([type=file])";
    await page.waitForSelector(field);
    await page.$eval(field, (i) => (i.value = ""));
    await page.type(field, text);
    await page.keyboard.press("Enter");
  };
  const playlistNamed = async (name) => (await read({ kind: "playlists" })).playlists.find((p) => p.name === name);
  const name = `Check ${Date.now() % 100000}`;
  await noPane();
  await hash("#/playlists", "playlists");
  await page.click("#new-playlist");
  await named(name);
  await page.waitForFunction(async (n) => (await window.read({ kind: "playlists" })).playlists.some((p) => p.name === n), { timeout: 30000, polling: 250 }, name);
  const made = await playlistNamed(name);
  // Three songs of an album, added from each one's menu.
  const far = album("Far Side", "Nori E2E Two");
  await hash(`#/album/${far}`, "album");
  for (let i = 0; i < 3; i++) {
    await (await page.$$(".songs li button[aria-label='More']"))[i].click();
    await pickInMenu("Add to playlist");
    // The picker: the playlist found by its name, then picked.
    await page.waitForSelector("#playlist-picker input");
    await page.type("#playlist-picker input", name);
    await page.waitForFunction((n) => [...document.querySelectorAll("#playlist-picker .row:not(.new) .text .clip:first-child")].some((t) => t.textContent.trim() === n), { timeout: 30000, polling: 100 }, name);
    await page.$$eval("#playlist-picker .row:not(.new)", (rows, n) => rows.find((r) => r.querySelector(".text .clip")?.textContent.trim() === n).click(), name);
    await page.waitForFunction(async ([id, n]) => (await window.read({ kind: "playlist", id })).songs.length === n, { timeout: 30000, polling: 250 }, [made.id, i + 1]);
  }
  // A song the playlist has: the picker says so and offers it nothing to add.
  await (await page.$$(".songs li button[aria-label='More']"))[0].click();
  await pickInMenu("Add to playlist");
  const held = await page.waitForFunction(
    (n) => {
      const row = [...document.querySelectorAll("#playlist-picker .row:not(.new)")].find((r) => r.querySelector(".text .clip")?.textContent.trim() === n);
      return row && { disabled: row.disabled, says: row.querySelector(".sub")?.textContent.trim() };
    },
    { timeout: 30000, polling: 100 },
    name,
  );
  const mark = await held.jsonValue();
  if (!mark.disabled || mark.says !== "Has it") throw new Error(`the picker shows a playlist that has the song as ${JSON.stringify(mark)}`);
  await page.keyboard.press("Escape");
  const songsOf = async () => (await read({ kind: "playlist", id: made.id })).songs.map((s) => s.title);
  const added = await songsOf();
  await hash(`#/playlist/${made.id}`, "playlist");
  await page.click(".hero h1", { button: "right" });
  await pickInMenu("Edit playlist");
  await page.waitForSelector("dialog.menu input.field");
  if (await page.$eval("dialog.menu input.field", (i) => i.value) !== name) throw new Error("playlist name missing from editor");
  await page.keyboard.press("Escape");
  await page.click(".hero .art", { button: "right" });
  await pickInMenu("Edit playlist");
  await page.waitForSelector("dialog.menu .picture:enabled");
  const file = await page.$("dialog.menu input[type=file]");
  await file.uploadFile(fileURLToPath(new URL("../../crates/covers/testdata/photo.jpg", import.meta.url)));
  await page.waitForFunction(() => document.querySelector("dialog.menu .preview img")?.src.startsWith("blob:"));
  await named(`${name} renamed`);
  await page.waitForFunction(async (n) => (await window.read({ kind: "playlists" })).playlists.some((p) => p.name === n), { timeout: 30000, polling: 250 }, `${name} renamed`);
  // The page is drawn again with the new name: its rows before that are gone.
  await page.waitForFunction((n) => document.querySelector(".hero h1")?.textContent === n, { timeout: 30000, polling: 100 }, `${name} renamed`);
  await page.waitForSelector(".songs li");
  await drag(".songs li:first-child [data-handle]", ".songs li:nth-child(2) [data-handle]");
  await page.waitForFunction(async ([id, t]) => (await window.read({ kind: "playlist", id })).songs[1]?.title === t, { timeout: 30000, polling: 250 }, [made.id, added[0]]);
  const reordered = await songsOf();
  await page.waitForSelector(".songs li");
  await (await page.$$(".songs li button[aria-label='More']"))[2].click();
  await pickInMenu("Remove from playlist");
  await page.waitForFunction(async (id) => (await window.read({ kind: "playlist", id })).songs.length === 2, { timeout: 30000, polling: 250 }, made.id);
  const removed = await songsOf();
  await hash(`#/search/${encodeURIComponent(name)}`, "search");
  await page.waitForSelector(`#search-top[data-title="${name} renamed"]`);
  await page.click("#search-top .title", { button: "right" });
  await pickInMenu("Edit playlist");
  await named(name);
  await page.waitForSelector(`#search-top[data-title="${name}"]`);
  // Turn the heart both ways and restore it, even if a previous run left the song starred.
  const first = (await read({ kind: "album", id: far })).songs[0];
  let stayed = true, favorited = false;
  for (const on of [!first.starred, !!first.starred]) {
    await hash(`#/album/${far}`, "album");
    await page.click(".songs li button[aria-label='More']");
    await pickInMenu(on ? "Add to favorites" : "Remove from favorites");
    // The menu stays open, its seal turned the other way.
    const turned = on ? "Remove from favorites" : "Add to favorites";
    const open = await page.waitForSelector(`dialog.menu .glyph[aria-label='${turned}'], .popover .glyph[aria-label='${turned}']`, { timeout: 5000 }).then(() => true, () => false);
    stayed &&= open;
    await page.waitForFunction(async (id, on) => {
      const songs = (await window.read({ kind: "starred" })).songs;
      return songs.some((s) => s.id === id) === on;
    }, { timeout: 30000, polling: 250 }, first.id, on);
    if (on) {
      await hash("#/favorites", "favorites");
      favorited = await page.waitForFunction((t) => {
        const rows = document.querySelectorAll(".songs li");
        return [...rows].some((row) => row.querySelector(".title")?.textContent === t && row.querySelector(".starred"));
      }, { timeout: 30000 }, first.title).then(() => true, () => false);
    }
  }
  // The playlist deleted.
  await hash(`#/playlist/${made.id}`, "playlist");
  await page.click(".hero-actions button[aria-label='More']");
  await pickInMenu("Delete playlist");
  // Asked first, in the page's own dialog.
  await page.waitForSelector("#confirm-yes");
  await page.click("#confirm-yes");
  await page.waitForFunction(async (id) => !(await window.read({ kind: "playlists" })).playlists.some((p) => p.id === id), { timeout: 30000, polling: 250 }, made.id);
  report.edit = { added, reordered, removed, favorited, stayed, deleted: true };
  expect(added.length === 3 && reordered[1] === added[0] && reordered[0] === added[1] && removed.length === 2 && favorited && stayed, "playlists are made, filled, renamed, reordered, emptied and deleted, and hearts show on Favorites with the menu left open");
}

if (!only || only.includes("stale")) {
  // A group of two profiles of one server: a playlist and an album have one id in both members. Each opened
  // as the first member's, then as the second's while that read is held: nothing of the first's shows
  // meanwhile (no rows, no edits); once read, the second's rows and edits show, and an edit then goes to the
  // second.
  await noPane();
  const blue = album("First Light", "Beta Band");
  const name = `Stale ${Date.now() % 100000}`;
  await ask("change", { kind: "createPlaylist", name, songs: (await read({ kind: "album", id: blue })).songs.slice(0, 2) });
  const made = await (await page.waitForFunction(async (n) => (await window.read({ kind: "playlists" })).playlists.find((p) => p.name === n), { timeout: 30000, polling: 250 }, name)).jsonValue();
  await hash("#/settings/Servers", "settings");
  const first = await openProfile();
  const second = await addProfile();
  const { group } = await makeGroup("Stale Doors", [first.id, second.id]);
  const unwatch = await watchCalls();
  /** What the page draws of an item's songs: its rows, its ⋯ menu, its rows' handles. */
  const drawn = () =>
    page.evaluate(() => ({
      rows: document.querySelectorAll("#main .songs li").length,
      more: !!document.querySelector("#main .hero-actions button[aria-label='More']"),
      handles: document.querySelectorAll("#main .songs [data-handle]").length,
    }));
  /** Opens `kind` `id` as the first member's, then as the second's with that read held: what is drawn while
   * it is held, and once it is in. */
  const swap = async (kind, id) => {
    const at = (member) => `#/${kind}/${encodeURIComponent(id)}/${encodeURIComponent(member.id)}`;
    await hash(at(first), kind);
    await page.waitForSelector("#main .songs li");
    await page.evaluate(
      (h, source) => {
        window.holding = source;
        window.nori.page = undefined;
        location.hash = h;
      },
      at(second),
      second.id,
    );
    await page.waitForFunction(() => window.held.length > 0, { timeout: 10000 });
    // A frame drawn for the new address.
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
    const held = await drawn();
    await page.evaluate(() => {
      window.holding = null;
      window.held.splice(0).forEach((send) => send());
    });
    await page.waitForFunction((k) => window.nori.page === k, { timeout: 30000 }, kind);
    return { held, read: await drawn() };
  };
  /** Drags the first row down: where the change was sent, and whether the second member holds
   * the move. */
  const moveFirstDown = async () => {
    const titles = await page.$$eval("#main .songs li .title", (t) => t.map((x) => x.textContent));
    await drag(".songs li:first-child [data-handle]", ".songs li:nth-child(2) [data-handle]");
    const change = await (await page.waitForFunction(() => window.sent.map((c) => c.call === "change" && window.unpack(c.args[0])).find((c) => c?.kind === "movePlaylistSong"), { timeout: 10000 })).jsonValue();
    const moved = await page.waitForFunction(async (id, source, t) => (await window.read({ kind: "playlist", id, source })).songs[1]?.title === t, { timeout: 30000, polling: 250 }, made.id, second.id, titles[0]).then(() => true, () => false);
    return { to: change.playlist, moved };
  };
  const playlistSwap = await swap("playlist", made.id);
  // Without its edits there is nothing to move.
  const edit = playlistSwap.read.handles ? await moveFirstDown() : null;
  const albumSwap = await swap("album", blue);
  // Left as found: the playlist deleted, the group and the second profile removed, the first open.
  await unwatch();
  await ask("change", { kind: "deletePlaylist", playlist: { id: made.id, source: first.id } });
  await hash("#/settings/Servers", "settings");
  await removeProfile(group.id);
  // The group in use gone, the first opens and the list is drawn again over it.
  await profilesListed(2, first.id);
  await removeProfile(second.id);
  await profilesListed(1, first.id);
  report.stale = { playlist: playlistSwap, edit, album: albumSwap };
  expect(playlistSwap.held.rows === 0 && !playlistSwap.held.more && playlistSwap.held.handles === 0, "a member's playlist opened over another member's of the same id shows none of its rows or edits while it reads");
  expect(playlistSwap.read.rows === 2 && playlistSwap.read.more && playlistSwap.read.handles === 2, "once read, a member's playlist shows its rows and its edits");
  expect(edit?.to.id === made.id && edit.to.source === second.id && !edit.to.mixed && edit.moved, "an edit goes to the member whose playlist is shown, and that member holds it");
  expect(albumSwap.held.rows === 0 && !albumSwap.held.more && albumSwap.read.rows > 0 && albumSwap.read.more, "a member's album opened over another member's of the same id shows none of its songs while it reads");
}

if (!only || only.includes("historyswitch")) {
  // History's next page, asked before another profile opens and answered after, is not added to the other
  // profile's list; a next page that fails is said, and nearing the end again asks again. Its reads are
  // answered here (`history`), so the list is long enough to read on.
  await noPane();
  await hash("#/settings/Servers", "settings");
  const first = await openProfile();
  const second = await addProfile();
  // The pages read again once its index is filled, which would take a page answered here.
  await indexed();
  await switchTo(first.id);
  await profilesListed(2, first.id);
  const tracks = (await read({ kind: "album", id: album("Long Album", "Nori E2E") })).songs;
  const history = (n, next) => ({ songs: Array.from({ length: n }, (_, i) => tracks[i % tracks.length]), next });
  await page.evaluate(() => {
    const post = Worker.prototype.postMessage;
    Object.assign(window, { firstPages: [], nextPages: [], unfake: () => (Worker.prototype.postMessage = post) });
    Worker.prototype.postMessage = function (m, ...rest) {
      const q = m?.call === "read" ? window.unpack(m.args[0]) : null;
      if (q?.kind !== "history") return post.call(this, m, ...rest);
      const answer = (value, error) => this.onmessage({ data: error === undefined ? { id: m.id, value: JSON.stringify(value) } : { id: m.id, error } });
      if (q.after) window.nextPages.push(answer);
      else setTimeout(() => answer(window.firstPages.shift()));
    };
  });
  const rows = () => page.$$eval("#main .songs li", (l) => l.length);
  const toEnd = () => page.evaluate(() => document.querySelector("#main .songs li:last-child").scrollIntoView());
  const asked = (n) => page.waitForFunction((x) => window.nextPages.length === x, { timeout: 10000 }, n).then(() => true, () => false);
  await page.evaluate((a, b) => window.firstPages.push(a, b), history(60, { startedMs: 2, row: 0 }), history(2, null));
  await hash("#/history", "history");
  await page.waitForFunction(() => document.querySelectorAll("#main .songs li").length === 60, { timeout: 10000 });
  await toEnd();
  const readOn = await asked(1);
  await switchTo(second.id);
  await page.waitForFunction(() => document.querySelectorAll("#main .songs li").length === 2, { timeout: 30000 });
  await page.evaluate((p) => window.nextPages[0](p), history(4, { startedMs: 1, row: 0 }));
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  const afterSwitch = await rows();
  await page.evaluate((a) => window.firstPages.push(a), history(60, { startedMs: 2, row: 0 }));
  await switchTo(first.id);
  await page.waitForFunction(() => document.querySelectorAll("#main .songs li").length === 60, { timeout: 30000 });
  await toEnd();
  await asked(2);
  await page.evaluate(() => window.nextPages[1](undefined, { kind: "transport", failureKind: "Timeout", detail: "" }));
  const toast = await page.waitForSelector(".toast", { timeout: 5000 }).then((t) => t.evaluate((x) => x.textContent), () => "");
  await page.evaluate(() => document.querySelector("#main .songs li").scrollIntoView());
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
  await toEnd();
  const askedAgain = await asked(3);
  await page.evaluate(() => window.unfake());
  await hash("#/settings/Servers", "settings");
  await removeProfile(second.id);
  await profilesListed(1, first.id);
  report.historyswitch = { readOn, afterSwitch, toast, askedAgain };
  expect(readOn && afterSwitch === 2, "History's next page asked before another profile opened is not added to that profile's list");
  expect(toast.startsWith("Couldn’t load this page") && askedAgain, "History's next page that fails is said, and nearing the end again asks again");
}

if (!only || only.includes("switch")) {
  // Another profile opened from the top bar's profile menu with a search showing: its results go and the
  // same query is asked of the profile open now; on a playlist page then, its menu's Rename goes through.
  await noPane();
  await hash("#/settings/Servers", "settings");
  const first = await openProfile();
  const name = `Switch ${Date.now() % 100000}`;
  const far = album("Far Side", "Nori E2E Two");
  await ask("change", { kind: "createPlaylist", name, songs: (await read({ kind: "album", id: far })).songs.slice(0, 2) });
  const made = await (await page.waitForFunction(async (n) => (await window.read({ kind: "playlists" })).playlists.find((p) => p.name === n), { timeout: 30000, polling: 250 }, name)).jsonValue();
  const second = await addProfile();
  await switchTo(first.id);
  await profilesListed(2, first.id);
  await hash("#/search/far%20song", "search");
  await page.waitForSelector("#main .few li, #main .songs li", { timeout: 30000 });
  const unwatch = await watchCalls();
  await switchTo(second.id);
  const searchedAgain = await page.waitForFunction(() => {
    const asked = window.sent.some((c) => c.call === "search_typed" && c.args[0] === "far song");
    return asked && [...document.querySelectorAll("#main .few .title, #main .songs .title")].some((row) => row.textContent.startsWith("Far Song "));
  }, { timeout: 15000 }).then(() => true, () => false);
  await unwatch();
  await hash(`#/playlist/${encodeURIComponent(made.id)}`, "playlist");
  await page.waitForSelector("#main .songs li");
  await page.click("#main .hero-actions button[aria-label='More']");
  await pickInMenu("Edit playlist");
  await page.waitForSelector("dialog input.field");
  await page.$eval("dialog input.field", (f) => (f.value = ""));
  await page.type("dialog input.field", `${name} again`);
  await page.keyboard.press("Enter");
  const renamedAfter = await page.waitForFunction(async (id, n) => (await window.read({ kind: "playlist", id })).playlist?.name === n, { timeout: 30000, polling: 250 }, made.id, `${name} again`).then(() => true, () => false);
  await hash("#/settings/Servers", "settings");
  await ask("change", { kind: "deletePlaylist", playlist: { id: made.id } });
  await switchTo(first.id);
  await profilesListed(2, first.id);
  await removeProfile(second.id);
  await profilesListed(1, first.id);
  report.switch = { searchedAgain, renamedAfter };
  expect(searchedAgain, "a search showing as another profile opens is asked again of that one");
  expect(renamedAfter, "after a switch, a playlist editor goes through");
}

if (!only || only.includes("filterswitch")) {
  // The Filter's choices look through the whole index: opening Albums or Songs does not ask for them, Filter
  // does, once, and its dialog opens with them all in. As another profile opens under the page the filter
  // picked goes, and the choices are read again for the next press.
  await noPane();
  await hash("#/settings/Servers", "settings");
  const first = await openProfile();
  const second = await addProfile();
  await switchTo(first.id);
  await profilesListed(2, first.id);
  const unwatch = await watchCalls();
  const facetReads = () => page.evaluate(() => window.sent.filter((c) => c.call === "library_facets").length);
  /** Presses Filter; the rows of choices in its dialog as it first shows. */
  const pressFilter = async () => {
    await page.evaluate(() => {
      window.firstRows = new Promise((done) => {
        const look = () => {
          const d = document.querySelector("dialog.menu");
          if (d) done(d.querySelectorAll("button.group-row").length);
          else requestAnimationFrame(look);
        };
        look();
      });
    });
    await page.click(".bar .chip.filter");
    return page.evaluate(() => window.firstRows);
  };
  const shutFilter = async () => {
    await page.keyboard.press("Escape");
    await page.waitForFunction(() => !document.querySelector("dialog.menu"));
  };
  const listDrawn = () => page.waitForSelector("#main .songs li, #main .grid .card", { timeout: 30000 });
  const filtered = async (path, top) => {
    await page.evaluate(() => (window.sent = []));
    await hash(path, top);
    // The sheet's first row is the Favorites switch; its facets are the buttons under it.
    await page.waitForSelector(".bar .chip.filter", { timeout: 30000 });
    // The list is drawn, and what might follow it has had its time.
    await listDrawn();
    await new Promise((r) => setTimeout(r, 1000));
    const opening = await facetReads();
    const rows = await pressFilter();
    await page.waitForSelector("dialog button.group-row");
    const rowsAfter = (await page.$$("dialog button.group-row")).length;
    await shutFilter();
    await pressFilter();
    const pressed = await facetReads();
    await page.click("dialog button.group-row");
    await page.waitForFunction(() => document.querySelectorAll("dialog button.group-row").length > 1);
    await (await page.$$("dialog button.group-row"))[1].click();
    await page.keyboard.press("Escape");
    await page.waitForSelector(".bar .active-filter", { timeout: 5000 });
    await page.evaluate(() => (window.sent = []));
    await switchTo(second.id);
    await listDrawn();
    const chip = !!(await page.$(".bar .active-filter"));
    const rowsThere = await pressFilter();
    const left = { chip, opening, pressed, rows, rowsAfter, rowsThere, facets: await facetReads() };
    await shutFilter();
    await switchTo(first.id);
    return left;
  };
  report.filterswitch = {};
  for (const [pageName, path, reportKey] of [
    ["albums", "#/albums/alphabeticalByName", "albumsLeft"],
    ["songs", "#/songs", "songsLeft"],
  ]) {
    const left = await filtered(path, pageName);
    report.filterswitch[reportKey] = left;
    expect(left.opening === 0 && left.pressed === 1, `opening ${pageName} leaves the filter's choices unread, and pressing Filter twice reads them once`);
    expect(left.rows > 0 && left.rows === left.rowsAfter && left.rowsThere > 0, `the Filter on ${pageName} opens with all its choices in`);
    expect(!left.chip && left.facets === 1, `another profile opened on ${pageName} drops the filter picked and reads the filter's choices again`);
  }
  await unwatch();
  await hash("#/settings/Servers", "settings");
  await removeProfile(second.id);
  await profilesListed(1, first.id);
}

if (!only || only.includes("crash")) {
  // A panic aborts the player's module: the worker goes, another starts over the saved session, at the
  // song and place this page saw last, playing on.
  await playAlbum(album("Second Wind", "Alpha Waves"));
  await heardFor(3, (await facts()).heard);
  const was = await now();
  await crashPlayer();
  await page.waitForFunction(async () => (await window.now()).positionMs > window.nori.restartedAt.ms + 1500, { timeout: 30000, polling: 250 });
  const back = await now();
  report.crash = { song: [was.song?.title, back.song?.title], ms: [was.positionMs, back.positionMs], state: back.state, said: (await facts()).restartedAt };
  expect(back.song?.id === was.song?.id && back.positionMs >= was.positionMs && back.state === "Playing", "after a crash the player plays on at the song and place it was");
}

if (!only || only.includes("seals")) {
  // A song starred elsewhere (on the server itself) while its album shows: once the player hears the marks
  // moved (here: started again over the saved queue, whose favourites it reads anew), the row's seal follows
  // through the lists' asks for their seals, the page not read again.
  await playAlbum(album("Second Wind", "Alpha Waves"));
  await heardFor(3, (await facts()).heard);
  const blue = album("First Light", "Beta Band");
  const song = (await read({ kind: "album", id: blue })).songs.find((s) => !s.starred);
  await hash(`#/album/${blue}`, "album");
  const sealed = (t) => [...document.querySelectorAll("#main .songs li")].some((r) => r.querySelector(".title")?.textContent === t && !!r.querySelector(".starred"));
  const before = await page.evaluate(sealed, song.title);
  await subsonic("star", song.id);
  const unwatch = await watchCalls();
  await crashPlayer();
  const after = await page.waitForFunction(sealed, { timeout: 30000, polling: 100 }, song.title).then(() => true, () => false);
  const calls = await page.evaluate(() => window.sent.map((c) => c.call));
  await unwatch();
  await subsonic("unstar", song.id);
  report.seals = { song: song.title, before, after, reads: calls.filter((c) => c === "read").length, asks: calls.filter((c) => c === "seals").length };
  expect(!before && after && report.seals.reads === 0 && report.seals.asks > 0, "a song starred elsewhere while its album shows is sealed there once the player hears it, the page not read again");
}

if (!only || only.includes("reopen")) {
  // A page closed while it plays comes back with its queue, paused at the song and place it left.
  await playAlbum(album("Second Wind", "Alpha Waves"), 1);
  await ask("seek", 20000);
  await page.waitForFunction(async () => (await window.now()).positionMs > 23000, { timeout: 30000, polling: 100 });
  const previousVolume = (await now()).volume;
  await ask("volume", 0.27);
  const was = await now();
  await page.reload({ waitUntil: "load" });
  await page.waitForFunction(async () => window.nori?.playerReadyAt !== undefined && (await window.now())?.song, { timeout: 60000, polling: 250 });
  const back = await now();
  expect(Math.abs(back.volume - 0.27) < 0.001, "the browser restores its volume before playback resumes");
  await ask("volume", previousVolume);
  report.reopen = { song: [was.song?.title, back.song?.title], ms: [was.positionMs, back.positionMs], state: back.state, queue: [was.queue.length, back.queue.length] };
  expect(back.song?.id === was.song?.id && back.state === "Idle" && Math.abs(back.positionMs - was.positionMs) < 1500 && back.queue.length === was.queue.length, "a page closed while it plays comes back paused at the song and place it left, with its queue");
}

if (!only || only.includes("tabs")) {
  // One tab owns the databases: a second shows that nori is open elsewhere, and takes it over on asking.
  const second = await browser.newPage();
  await second.goto(url, { waitUntil: "load" });
  await second.waitForFunction(() => window.nori?.elsewhere, { timeout: 30000 });
  // It loads again once the first tab lets go; a wait begun across that load can miss the new page.
  const reloaded = second.waitForNavigation({ waitUntil: "load" });
  await second.click("#use-here");
  // A tab in the background draws no frames: polled by time.
  await page.waitForFunction(() => window.nori.movedAway, { timeout: 30000, polling: 250 });
  // A call after that fails at once: no worker is left to answer it.
  const callNow = (p) => p.evaluate(() => Promise.race([window.ask("now").then(() => "answered", () => "failed"), new Promise((r) => setTimeout(() => r("hung"), 5000))]));
  const after = await callNow(page);
  expect(after === "failed", `a call after another tab took over fails, not hangs (${after})`);
  await reloaded;
  await second.waitForFunction(() => window.nori.page === "home", { timeout: 60000 });
  const stored = await second.evaluate(() => window.nori.stored);
  report.tabs = { secondSawElsewhere: true, firstMovedAway: true, callAfter: after, secondHome: true, secondStored: stored };
  expect(stored, "the tab that took over keeps the databases in OPFS");
  await second.close();
  await page.bringToFront();
  // The closed tab lets the databases go a moment later.
  await page.evaluate(() => navigator.locks.request("nori-databases", () => {}));

  // Another tab gets the lock, but its core fails to load while this one asks to take over.
  const broken = await browser.newPage();
  await broken.setBypassServiceWorker(true);
  await broken.setRequestInterception(true);
  const isCore = (r) => r.url().endsWith("/pkg/core.wasm");
  broken.on("request", (r) => { if (!isCore(r)) void r.continue(); });
  const loading = broken.waitForRequest(isCore);
  await broken.goto(url);
  const core = await loading;
  await page.bringToFront();
  await page.click("#use-here");
  await page.waitForFunction(async () => (await navigator.locks.query()).pending.some((l) => l.name === "nori-databases"));
  const waiting = callNow(broken);
  await Promise.all([page.waitForNavigation(), core.abort()]);
  await page.waitForFunction(() => window.nori?.page !== undefined, { timeout: 60000 });
  await broken.waitForSelector(".starting .error");
  expect((await facts()).stored, "Use here opens the saved databases while the failed tab stays open");
  expect((await waiting) === "failed", "a call waiting for the first worker fails when it cannot start");
  expect(!broken.workers().length, "the failed tab stopped its worker");
  await broken.close();
}

if (!only || only.includes("visitor")) {
  // A public link opened in a browser with no profile: its songs on a page of nori's own, played from the
  // link alone, while Home and Library offer the profile whose adding ends the visit.
  const id = album("Second Wind", "Alpha Waves");
  const share = (await (await subsonic("createShare", id)).json())["subsonic-response"].shares.share[0];
  const visit = await browser.createBrowserContext();
  try {
    const guest = await visit.newPage();
    guest.on("pageerror", (e) => logs.push(`visitor pageerror: ${e}`));
    await guest.setViewport({ width: 1280, height: 800 });
    // A public picture is available once. Asking again for its colors must not cost
    // the header or full player an image the browser already has.
    const pictures = new Set();
    const art = fs.readFileSync(new URL("../../crates/covers/testdata/photo.jpg", import.meta.url));
    await guest.setRequestInterception(true);
    guest.on("request", (r) => {
      if (!new URL(r.url()).pathname.includes("/share/img/")) return void r.continue();
      if (pictures.has(r.url())) return void r.respond({ status: 429 });
      pictures.add(r.url());
      void r.respond({ contentType: "image/jpeg", headers: { "Access-Control-Allow-Origin": "*", "Cache-Control": "no-store" }, body: art });
    });
    // Chrome on macOS and Windows would ask to open the link in an installed nori, over the page.
    await guest.setUserAgent({ userAgent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36" });
    // A first visit must reach the songs even if the host hasn't answered the service worker request.
    await guest.evaluateOnNewDocument(() => {
      const register = navigator.serviceWorker.register.bind(navigator.serviceWorker);
      const waiting = new Promise((resume) => (window.installOffline = resume));
      navigator.serviceWorker.register = (...args) => waiting.then(() => register(...args));
    });
    await guest.goto(new URL(`share#t=a&i=${encodeURIComponent(id)}&n=Second%20Wind&u=${encodeURIComponent(share.url)}`, url), { waitUntil: "load" });
    await guest.waitForSelector(".songs li .play", { timeout: 30000 });
    await guest.evaluate(() => window.installOffline());
    const shown = await guest.evaluate(() => ({ title: document.querySelector("main h1")?.textContent.trim(), songs: document.querySelectorAll(".songs li .play").length }));
    const t0 = Date.now();
    await guest.click(".hero [data-key-play]");
    await guest.waitForFunction(async () => ((await window.nori.heard?.())?.seconds ?? 0) > 0, { timeout: 30000, polling: 20 });
    const firstSoundMs = Date.now() - t0;
    await heardFor(3, await guest.evaluate(() => window.nori.heard()), guest);
    const heard = await guest.evaluate(() => window.nori.heard());
    const playing = await guest.evaluate(() => window.now());
    const hasArt = (selector) => guest.waitForFunction((s) => document.querySelector(s)?.naturalWidth > 0, { timeout: 5000 }, selector).then(() => true, () => false);
    expect(await hasArt(".hero .art img") && await hasArt("#bar .art img"), "a share shows the playlist and playing song's pictures");
    const offers = [];
    for (const at of ["#/library", "#/home"]) {
      await guest.evaluate((h) => (location.hash = h), at);
      offers.push(await guest.waitForSelector("#wait-add-profile", { timeout: 10000 }).then(() => true, () => false));
    }
    await guest.click("#bar .art");
    expect(await hasArt("#full .art img"), "the full player keeps the share's cover after going Home");
    await guest.click("#full .close");
    await guest.waitForSelector("#full", { hidden: true });
    await guest.click("#wait-add-profile");
    await (await guest.waitForSelector('#add-profile [data-kind="subsonic"]')).click();
    for (const [field, words] of [["url", new URL(url).origin], ["user", "admin"], ["password", "admin"]]) await (await guest.waitForSelector(`#add-profile [data-field="${field}"]`)).type(words);
    await guest.click("#add-profile-add");
    await guest.waitForFunction(() => window.nori.page === "home" && window.nori.albums > 0 && !document.querySelector("#wait-add-profile"), { timeout: 30000, polling: 200 }).catch(() => {});
    const saved = (await callWorker(guest, "profiles")).saved;
    report.visitor = { ...shown, firstSoundMs, dry: heard.dry, state: playing.state, offers, saved: saved.map((p) => p.label) };
    expect(shown.title === "Second Wind" && shown.songs > 1, "a public link opens on a page of nori's own without a profile");
    expect(playing.state === "Playing" && heard.dry === 0, "its songs play from the link alone");
    expect(offers.every(Boolean), "a visitor's Library and Home offer to add a profile");
    expect(saved.length === 1 && saved[0].on && !saved[0].visitor, "the profile added is the only one left");
  } finally {
    await visit.close();
    await subsonic("deleteShare", share.id);
  }
}

if (!only || only.includes("offline")) {
  // The service worker keeps the shell and modules: a reload comes from it, and so does a start without
  // the network, the library from the databases. Nothing of the API or audio is kept.
  await page.waitForFunction(() => window.nori.serviceWorker, { timeout: 30000, polling: 250 });
  await page.evaluate(() => (location.hash = "#/"));
  await page.reload({ waitUntil: "load" });
  await page.waitForFunction(() => navigator.serviceWorker.controller !== null && window.nori?.page === "home", { timeout: 60000, polling: 250 });
  const reload = async () => {
    const t0 = Date.now();
    await page.reload({ waitUntil: "load" });
    await page.waitForFunction(() => window.nori?.page === "home" && window.nori.playerReadyAt !== undefined, { timeout: 60000, polling: 50 });
    return Date.now() - t0;
  };
  const cachedMs = await reload();
  await page.setOfflineMode(true);
  const offlineMs = await reload();
  const offline = await facts();
  await page.setOfflineMode(false);
  const kept = await page.evaluate(async () => {
    const all = [];
    for (const k of await caches.keys()) for (const r of await (await caches.open(k)).keys()) all.push(new URL(r.url).pathname);
    return all;
  });
  report.offline = { cachedReloadMs: cachedMs, offlineReloadMs: offlineMs, offlineHomeAlbums: offline.albums, kept: kept.length, api: kept.filter((u) => u.includes("/rest/") || u.includes("/nori/")).length };
  expect(offline.albums > 0 && report.offline.api === 0 && kept.some((u) => u.endsWith("player.wasm")), "without the network the client starts from its service worker, the library from its databases, and keeps no API answers");

  // A new build (here: web/dist's service worker under another hash) installs beside the running one
  // and takes over at the next load, its old files gone.
  const swFile = new URL("../dist/sw.js", import.meta.url);
  if (fs.existsSync(swFile)) {
    const was = fs.readFileSync(swFile, "utf8");
    // The server sends its brotli or gzip twin when there is one (web/build.sh writes them): those change too.
    const twins = [[".br", zlib.brotliCompressSync], [".gz", zlib.gzipSync]]
      .map(([suffix, pack]) => [new URL(`../dist/sw.js${suffix}`, import.meta.url), pack])
      .filter(([file]) => fs.existsSync(file))
      .map(([file, pack]) => ({ file, pack, was: fs.readFileSync(file) }));
    const build = (await page.evaluate(() => caches.keys())).find((k) => k.startsWith("nori-")).slice(5);
    const next = was.replaceAll(build, `${build}0`);
    fs.writeFileSync(swFile, next);
    for (const t of twins) fs.writeFileSync(t.file, t.pack(Buffer.from(next)));
    try {
      await page.evaluate(async () => (await navigator.serviceWorker.getRegistration()).update());
      await page.waitForFunction(async () => !!(await navigator.serviceWorker.getRegistration()).waiting, { timeout: 30000, polling: 250 });
      const before = await page.evaluate(() => caches.keys());
      await page.reload({ waitUntil: "load" });
      await page.waitForFunction(() => window.nori?.page !== undefined, { timeout: 60000, polling: 250 });
      const after = await page.evaluate(() => caches.keys());
      report.update = { before, after };
      expect(after.length === 1 && after[0] === `nori-${build}0`, "a new build takes over at the next load, the old one's files gone");
    } finally {
      fs.writeFileSync(swFile, was);
      for (const t of twins) fs.writeFileSync(t.file, t.was);
    }
  }
}

if (!only || only.includes("early")) {
  await page.close();
  report.early = await early(url);
  expect(report.early.state === "Playing" && report.early.index === 0 && report.early.queue >= report.early.albumSongs && report.early.queue < 2 * report.early.albumSongs, "a Play pressed while the player loads plays once");
  if (slow) {
    report.earlySlow = await early(slow);
    expect(report.earlySlow.playedDuringLoad && report.earlySlow.state === "Playing" && report.earlySlow.queue < 2 * report.earlySlow.albumSongs, "on a slow network a Play pressed while the player loads waits for it and plays once");
  }
}

/** A fresh page at `at` (`web/serve.py --kbps 400`: songs arriving at 400 kbit/s) plays an MP3 of 64 kbit/s:
 * the time from the click to the first sound, and 20 s heard after it. */
async function slowStart(at) {
  const p = await browser.newPage();
  await p.setViewport({ width: 1280, height: 800 });
  await p.goto(at, { waitUntil: "load" });
  await p.waitForFunction(() => window.nori?.coreMs !== undefined, { timeout: 60000 });
  await signIn(p, 60000);
  const id = album("Second Wind", "Alpha Waves");
  await p.evaluate((x) => (location.hash = `#/album/${x}`), id);
  await p.waitForSelector(".songs li .play");
  const t0 = Date.now();
  await (await p.$$(".songs li .play"))[0].click();
  await p.waitForFunction(async () => ((await window.nori.heard?.())?.seconds ?? 0) > 0, { timeout: 60000, polling: 20 });
  const firstSoundMs = Date.now() - t0;
  const before = await p.evaluate(() => window.nori.heard());
  await heardFor(20, before, p);
  const after = await p.evaluate(() => window.nori.heard());
  const n = await p.evaluate(() => window.now());
  await p.close();
  return { firstSoundMs, song: n.song?.title, heardS: Math.round(after.seconds - before.seconds), dry: after.dry - before.dry, underruns: n.underruns };
}

// A second address of the client whose songs arrive at 400 kbit/s (`web/serve.py --port 8082 --kbps 400`).
const throttled = process.env.THROTTLED_URL;
if (throttled && (!only || only.includes("slowstart"))) {
  report.slowStart = await slowStart(throttled);
  expect(report.slowStart.firstSoundMs < 2500 && report.slowStart.dry === 0 && report.slowStart.heardS >= 19, "at 400 kbit/s a song sounds within 2.5 s and plays on without running dry");
}

report.failures = failures;
console.log(JSON.stringify(report, null, 1));
if (logs.length) console.log(logs.slice(0, 40).join("\n"));
await browser.close();
process.exit(failures.length ? 1 : 0);
