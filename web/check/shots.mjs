// Screenshots of the web client at a desktop's and a phone's width, in Day, Night and Midnight and two
// seasons: Home, Library, an album, an artist, search, the player bar, the full player with lyrics and
// with the queue, the side sheet, the devices and a jam, Settings and Appearance. The theme is put back after.
// The jam meets on the sync server at SYNC_SERVER_ADDRESS (tools/sync-check.sh starts one); without it the
// devices show no jam:
//
//   python3 web/serve.py --port 8081 --server http://localhost:4533
//   node web/check/shots.mjs http://localhost:8081/ <directory> [SYNC_SERVER_ADDRESS]
import fs from "node:fs";
import puppeteer from "puppeteer-core";
import { chrome } from "./chrome.mjs";
import { albumList, fixture } from "./fixtures.mjs";
import { signIn } from "./signin.mjs";

const url = process.argv[2] ?? "http://localhost:8081/";
const out = process.argv[3] ?? "shots";
const server = process.argv[4];
fs.mkdirSync(out, { recursive: true });
const browser = await puppeteer.launch({
  executablePath: chrome(),
  headless: "new",
  args: ["--autoplay-policy=no-user-gesture-required", "--mute-audio"],
});
const page = await browser.newPage();
await page.setViewport({ width: 1280, height: 800 });
const ask = (call, ...args) => page.evaluate((c, a) => window.ask(c, ...a), call, args);
const read = async (q) => JSON.parse(await ask("read", JSON.stringify(q)));
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

/** Opens `h` and waits for its page (`top`) to be drawn and its covers to load. */
async function go(h, top) {
  await page.evaluate((x) => {
    window.nori.page = undefined;
    location.hash = x;
  }, h);
  await page.waitForFunction((t) => window.nori.page === t, { timeout: 30000 }, top);
  await page.waitForFunction(() => [...document.images].every((i) => {
    const r = i.getBoundingClientRect();
    return i.complete || r.bottom <= 0 || r.right <= 0 || r.top >= innerHeight || r.left >= innerWidth;
  }), { timeout: 10000 }).catch(() => {});
  await wait(250);
}

await page.goto(url, { waitUntil: "load" });
await page.waitForFunction(() => window.nori?.coreMs !== undefined, { timeout: 30000 });
await signIn(page, 60000);
await page.waitForFunction(() => window.nori.page === "home" && window.nori.playerReadyAt !== undefined, { timeout: 60000 });
const albums = await albumList(page);
const sung = fixture(albums, "Long Album", "Nori E2E");
const scrollAlbum = fixture(albums, "Second Wind", "Alpha Waves");
const artist = sung.artistId ?? (await read({ kind: "artists" })).artists[0].id;

// Something plays, with lyrics (Long Track 05's), and a jam is hosted.
await go(`#/album/${sung.id}`, "album");
await (await page.$$(".songs li .play"))[4].click();
await page.waitForFunction(async () => ((await window.nori.heard?.())?.seconds ?? 0) > 1, { timeout: 60000 });
await page.click("#bar [data-pane=lyrics]");
await page.waitForFunction(() => window.nori.lyrics, { timeout: 30000 });
await page.click("#bar [data-pane=lyrics]");
if (server) await ask("sync_server", server);
await ask("jam_open").catch(() => {});
await wait(1500);

const shot = (name) => page.screenshot({ path: `${out}/${name}.png` });
for (const [theme, season] of [["LIGHT", "AUTUMN"], ["DARK", "AUTUMN"], ["LIGHT", "WINTER"], ["MIDNIGHT", "WINTER"]]) {
  await ask("setting", "theme", theme);
  await ask("setting", "season", season);
  const look = `${{ LIGHT: "day", DARK: "night", MIDNIGHT: "midnight" }[theme]}-${season.toLowerCase()}`;
  for (const [width, height, scale, size] of [[1280, 800, 1, "desktop"], [390, 844, 2, "phone"]]) {
    await page.setViewport({ width, height, deviceScaleFactor: scale, isMobile: size === "phone", hasTouch: size === "phone" });
    // The page wears the theme it reads as it starts.
    await page.reload({ waitUntil: "load" });
    await page.waitForFunction(() => window.nori?.page !== undefined, { timeout: 60000 });
    const name = (what) => `${what}-${size}-${look}`;
    await go("#/home", "home");
    await shot(name("home"));
    await go("#/library", "all");
    await shot(name("library"));
    await go(`#/album/${sung.id}`, "album");
    await shot(name("album"));
    if (size === "phone") {
      if (scrollAlbum.id !== sung.id) await go(`#/album/${scrollAlbum.id}`, "album");
      const reachable = await page.$$eval(".songs li .play", (rows) => {
        const last = rows.at(-1);
        last.scrollIntoView({ block: "center" });
        const r = last.getBoundingClientRect();
        return last.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
      });
      if (!reachable) throw new Error("the phone's last song is covered by the mini-player");
      await shot(name("album-bottom"));
    }
    await go(`#/artist/${artist}`, "artist");
    await shot(name("artist"));
    await go("#/search/light", "search");
    await page.waitForFunction(() => window.nori.searched?.query === "light", { timeout: 30000 });
    await wait(300);
    await shot(name("search"));
    await go("#/settings", "settings");
    await shot(name("settings"));
    await go("#/settings/Look", "settings");
    await shot(name("appearance"));
    if (size === "desktop") {
      // The side sheet with the lyrics beside the page, then the queue, then the devices and the jam.
      await go(`#/album/${sung.id}`, "album");
      await page.click("#bar [data-pane=lyrics]");
      await wait(800);
      await shot(name("player-bar-lyrics"));
      await page.click("#side [data-pane=queue]");
      await wait(400);
      await shot(name("player-bar-queue"));
      await page.click("#bar [data-pane=devices]");
      await wait(400);
      await shot(name("devices"));
      await page.keyboard.press("Escape");
      await page.waitForSelector("#devices", { hidden: true });
      await page.click("#bar .art");
    } else {
      await shot(name("mini-player"));
      await page.click("#mini");
    }
    // The full player: as it opens, with the lyrics, with the queue.
    await page.waitForSelector("#full");
    await wait(600);
    if (size === "phone") {
      await shot(name("now-playing"));
      await page.click("#full [data-pane=lyrics]");
      await wait(800);
    }
    await shot(name("now-playing-lyrics"));
    await page.click("#full [data-pane=queue]");
    await wait(400);
    await shot(name("now-playing-queue"));
    if (size === "phone") {
      await page.click("#full [data-pane=devices]");
      await wait(400);
      await shot(name("devices"));
      await page.click("#full [data-pane=devices]");
      await page.waitForSelector("#devices", { hidden: true });
    }
    await page.click("#full .close");
  }
}
await ask("jam_close").catch(() => {});
await ask("setting", "theme", "SYSTEM");
await ask("setting", "season", "FOLLOW");
console.log(fs.readdirSync(out).filter((f) => f.endsWith(".png")).length, "screenshots in", out);
await browser.close();
