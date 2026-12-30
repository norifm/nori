// Pairing and profile sync in the browser against a real sync server (tools/sync-check.sh starts one), with a
// headless terminal (nori-cli --sync) as the other device. The page is served beside the fixture Navidrome
// (tools/dev-server.sh), so the synced profile plays in both:
//
//   python3 web/serve.py --port 8082 --server http://localhost:4533
//   node web/check/sync.mjs http://localhost:8082/ NORI_CLI SYNC_SERVER_ADDRESS [SHOTS_DIR]
//
// A new browser pairs from the welcome: it shows its code, the terminal takes it and confirms, and the
// browser opens the profile that came. Your devices lists the terminal online. Then the other way round:
// a new terminal shows its code, the browser pastes it and confirms, and the terminal gets the profile.
// The browser's Sync this profile asks before it stops, and Reset pairing leaves the group. With SHOTS_DIR,
// the sheet and Your devices are saved in Day and Night. NORI_CHECK_PRIVATE names a sync server with an auth
// key, as "ADDRESS KEY": a new browser gets a terminal's profile with them alone, the terminal gone.
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import puppeteer from "puppeteer-core";
import { chrome } from "./chrome.mjs";

const [url, cli, server, shots] = process.argv.slice(2);
if (!url || !cli || !server) {
  console.error("usage: node web/check/sync.mjs URL NORI_CLI SYNC_SERVER_ADDRESS [SHOTS_DIR]");
  process.exit(2);
}
const failures = [];
const logs = [];
const check = (ok, what) => {
  console.log(`  ${ok ? "PASS" : "FAIL"}  ${what}`);
  if (!ok) failures.push(what);
  return ok;
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const work = mkdtempSync(join(tmpdir(), "nori-web-sync."));

/** A headless terminal, one command a line, its answers read in order. */
class Terminal {
  constructor(name) {
    this.name = name;
    this.proc = spawn(cli, ["--sync", "--data", join(work, name), "--name", name], { stdio: ["pipe", "pipe", "inherit"] });
    this.answers = [];
    this.waiting = [];
    createInterface({ input: this.proc.stdout }).on("line", (line) => {
      if (line.startsWith("told ")) return;
      const w = this.waiting.shift();
      if (w) w(line);
      else this.answers.push(line);
    });
  }
  ask(command) {
    this.proc.stdin.write(command + "\n");
    return new Promise((done, failed) => {
      const t = setTimeout(() => failed(new Error(`${this.name} did not answer ${command}`)), 20000);
      this.waiting.push((line) => (clearTimeout(t), done(line)));
    });
  }
  /** Asks `command` until its answer matches `pattern`: the match, or null after `secs`. */
  async until(command, pattern, secs = 30) {
    const end = Date.now() + secs * 1000;
    let last = "";
    while (Date.now() < end) {
      last = await this.ask(command);
      const m = last.match(pattern);
      if (m) return m;
      await sleep(250);
    }
    console.log(`     (${this.name} last said: ${last})`);
    return null;
  }
  quit() {
    this.proc.stdin.end("quit\n");
  }
}

const browser = await puppeteer.launch({
  executablePath: chrome(),
  headless: "new",
  args: ["--mute-audio", "--disable-background-timer-throttling", "--disable-renderer-backgrounding"],
});
const terminals = [];
try {
  const ctx = await browser.createBrowserContext();
  const page = await ctx.newPage();
  await page.setViewport({ width: 1280, height: 800 });
  page.on("pageerror", (e) => {
    failures.push(String(e));
    logs.push(`pageerror: ${e.stack ?? e}`);
  });
  page.on("console", (m) => m.type() === "error" && !m.text().includes("404") && logs.push(`console: ${m.text()}`));
  await page.goto(url, { waitUntil: "load" });
  await page.waitForFunction(() => window.nori.coreMs !== undefined, { timeout: 60000 });
  await page.waitForSelector("#welcome", { timeout: 60000 });
  const ask = (call, ...args) => page.evaluate((c, a) => window.ask(c, ...a), call, args);
  const sync = async () => JSON.parse(await ask("sync_state", "{}"));
  const until = (f, arg, timeout = 30000) => page.waitForFunction(f, { timeout, polling: 250 }, arg).then(() => true, () => false);
  const shot = async (name) => shots && (await page.screenshot({ path: join(shots, `${name}.png`) }));
  await ask("sync_server", server);
  // Before any profile the page follows the system's appearance.
  await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: "light" }]);
  await shot("welcome-day");

  // A new browser pairs from the welcome with a terminal that has a profile of the page's server.
  const desk = new Terminal("Desk");
  terminals.push(desk);
  await desk.ask(`server ${server}`);
  await desk.ask(`add Home ${url.replace(/\/$/, "")} admin admin`);
  await page.click("#welcome-pair");
  check(await until(() => document.querySelector("#pair-code")), "the welcome shows this browser's code");
  await page.click("#paste-link");
  check(await until(() => document.querySelector("#pair-link")), "a browser with no profile can also take a code");
  await page.click("#show-code");
  check(await until(() => document.querySelector("#pair-code")), "switching back opens a new code");
  const shown = await sync();
  check(await until(() => /^[2-9A-HJKMNP-Z]{3}-[2-9A-HJKMNP-Z]{3}-[2-9A-HJKMNP-Z]{3}$/.test(document.querySelector("#pair-short")?.textContent ?? "")), "and the short code to type beside it");
  await shot("pair-code-day");
  await desk.ask(`take ${shown.code}`);
  const asked = await desk.until("pairing", /Confirm/);
  check(await until(() => document.querySelector("#pair-join-title")), "the browser is asked to join the terminal's devices");
  const joinWords = (await page.$eval("#pair-words", (e) => e.textContent)).trim().split(/\s+/);
  check(asked && joinWords.length === 3 && joinWords.every((w) => asked.input.includes(`"${w}"`)), "both screens show the same three words");
  await shot("pair-join-day");
  await desk.ask("confirm keep");
  await page.click("#pair-join");
  check(await until(() => window.nori.page === "home", undefined, 60000), "the browser pairs and opens the profile that came");
  check((await sync()).paired, "the browser is paired");
  check(await desk.until("devices", /Chrome \([^)]+\):online/), "the terminal lists the browser online");

  // A library on another device needs its owner, never this browser's folder permission.
  // The two-terminal check in tools/sync-check.py supplies the silent files.
  const music = process.env.NORI_CHECK_MUSIC;
  if (music) {
    await desk.ask(`files Rehearsals ${music}`);
    check(await until(async () => JSON.parse(await window.ask("profiles")).list.some((p) => p.label === "Rehearsals")), "the desk's local library is available");
    const openProfile = async (label) => {
      await page.click("#profile-mark");
      const button = await page.waitForFunction((name) => [...document.querySelectorAll(".popover .popover-item.profile")].find((b) => b.innerText.includes(name)), {}, label);
      await button.asElement().click();
      await button.dispose();
      await until(() => window.nori.page === "home");
    };
    await openProfile("Rehearsals");
    check(await until(() => document.querySelector(".library-wait a")) && !(await ask("local_waits")), "the closed library points to Your devices without asking for a folder");
    await shot("files-away");
    await page.evaluate(() => (location.hash = "#/favorites"));
    check(await until(() => window.nori.page === "favorites" && document.querySelector(".library-wait")), "favorites wait for the owner too");
    await desk.ask("sync off");
    await desk.ask("open");
    check(await desk.until("like Morning Light", /^like Morning Light$/), "the owner likes a song");
    check(await desk.until("favorites", /Morning Light/), "the owner keeps the change while sync is off");
    check(await page.$(".library-wait"), "the library stays private while the owner has sync off");
    await desk.ask("sync on");
    check(await until(() => !document.querySelector(".library-wait") && document.body.innerText.includes("Morning Light")), "the owner's favorites open automatically");
    await page.reload({ waitUntil: "load" });
    check(await until(() => document.body.innerText.includes("Morning Light"), undefined, 60000), "the paired library also opens on a reload");
    check(JSON.parse(await ask("profiles")).picks, "the owner's library keeps profile management available");

    // Albums mounts its grid only when the owner is available. The waiting page itself
    // must allow startup to finish, or a fresh tab can wait for that grid indefinitely.
    await page.evaluate(() => (location.hash = "#/albums"));
    const observe = await page.evaluateOnNewDocument(() => {
      const frame = () => {
        if (document.querySelector(".library-wait button")) window.sawConnect = true;
        else if (!window.nori?.playerReadyAt) requestAnimationFrame(frame);
      };
      requestAnimationFrame(frame);
    });
    await page.reload({ waitUntil: "load" });
    await page.removeScriptToEvaluateOnNewDocument(observe.identifier);
    check(await until(() => window.nori.playerReadyAt !== undefined && document.querySelector("a[href*='album/']"), undefined, 60000), "a paired Albums link connects automatically on a regular connection");
    check(await page.evaluate(() => !window.sawConnect), "automatic startup never flashes a Connect button");
    await page.evaluate(() => (location.hash = "#/favorites"));

    // With Data Saver the browser keeps its smaller worker. The player runs the remote,
    // so the reader must be able to start it without playing a song or picking a folder.
    const save = await page.evaluateOnNewDocument(() => Object.defineProperty(navigator.connection, "saveData", { value: true }));
    await page.reload({ waitUntil: "load" });
    await page.removeScriptToEvaluateOnNewDocument(save.identifier);
    check(await until(() => window.nori.playerEarly === false && document.querySelector(".library-wait button")), "Data Saver offers to connect without loading the player");
    check(!(await page.$(".page-head .find")), "favorites hide unavailable actions before connecting");
    check(await page.evaluate(() => window.nori.playerReadyAt === undefined) && !(await ask("local_waits")), "the paired folder stays on its owner");
    await page.click(".library-wait button");
    check(await until(() => window.nori.playerReadyAt !== undefined && document.body.innerText.includes("Morning Light"), undefined, 60000), "Connect opens the same favorites without starting playback");

    // Leave the browser on an older order, then retry from the version the owner kept.
    const openTour = async () => {
      await page.evaluate(() => (location.hash = "#/playlists"));
      const link = await page.waitForFunction(() => [...document.querySelectorAll('a[href^="#/playlist/"]')].find((a) => a.innerText.includes("Tour")));
      await link.asElement().click();
      await link.dispose();
    };
    const tourOrder = (order) => until((expected) => [...document.querySelectorAll(".songs li .title")].map((e) => e.textContent).join("|") === expected, order);
    const removeNightDrive = async () => {
      const row = await page.waitForFunction(() => [...document.querySelectorAll(".songs li")].find((li) => li.querySelector(".title")?.textContent === "Night Drive")?.querySelector("button.more"));
      await row.asElement().click();
      await row.dispose();
      const remove = await page.waitForFunction(() => [...document.querySelectorAll('button[role="menuitem"]')].find((b) => b.textContent.trim() === "Remove from playlist"));
      await remove.asElement().click();
      await remove.dispose();
    };
    await openTour();
    check(await tourOrder("Morning Light|Night Drive|Silver Rain"), "the browser opens the owner's three songs in playlist order");
    check((await desk.ask("remove-row Tour 0")) === "removed Tour 0", "the computer removes Morning Light while the browser still shows it");
    await removeNightDrive();
    check(await until(() => document.body.innerText.includes("This playlist changed.")), "a stale position asks the listener to reopen the playlist");
    check((await desk.ask("playlists")) === "playlists Tour:2", "Silver Rain was not deleted in place of Night Drive");
    await shot("row-stale");
    await openTour();
    check(await tourOrder("Night Drive|Silver Rain"), "reopening the playlist shows the current order");
    await removeNightDrive();
    check((await tourOrder("Silver Rain")) && (await desk.ask("playlists")) === "playlists Tour:1", "retrying removes just Night Drive");
    await shot("row-fresh");

    await openProfile("Home");
    await desk.ask("remove Rehearsals");
    check(await until(async () => JSON.parse(await window.ask("profiles")).list.length === 1), "switching profiles and removing the library still work");
  }

  // Your devices lists the terminal, in Day and in Night.
  await page.evaluate(() => (location.hash = "#/devices"));
  check(await until(() => [...document.querySelectorAll("#your-devices .group-row")].some((r) => r.textContent.includes("Desk") && r.textContent.includes("Online"))), "Your devices lists the terminal online");
  for (const [theme, name] of [["LIGHT", "day"], ["DARK", "night"]]) {
    await ask("setting", "theme", theme);
    await page.reload({ waitUntil: "load" });
    await until(() => document.querySelector("#your-devices"), undefined, 60000);
    await shot(`your-devices-${name}`);
  }

  // The other way round: a new terminal shows its code, the browser types its short code and confirms.
  // First a short code nobody shows: the browser says so, naming the server it looked on.
  await page.click("#pair-device");
  await until(() => document.querySelector("#paste-link"));
  await page.click("#paste-link");
  await page.type("#pair-link", "zzz zzz zzz");
  await page.click("#show-code");
  check(!(await page.$("#pair-link")), "showing this device's code hides manual entry");
  await page.click("#paste-link");
  check(await until(() => document.querySelector("#pair-link")?.value === "zzz zzz zzz"), "the draft survives switching back");
  await page.click("#pair-take");
  check(await until((s) => document.querySelector("#pair-refused")?.textContent.includes(s), server, 30000), "a short code nobody shows names the sync server it tried");
  await shot("pair-no-device-night");
  const laptop = new Terminal("Laptop");
  terminals.push(laptop);
  await laptop.ask(`server ${server}`);
  const code = (await laptop.ask("code")).match(/^pairing Code (\S+) (\S+)$/) ?? (await laptop.until("pairing", /^pairing Code (\S+) (\S+)$/));
  check(!!code, "the new terminal shows a code and a short code");
  await page.click("#pair-link", { count: 3 });
  await page.type("#pair-link", code[2].toLowerCase().replace(/-/g, " "));
  await shot("pair-typed-night");
  await page.click("#pair-take");
  check(await until(() => document.querySelector("#pair-confirm-title")), "the browser asks before giving its sign-ins");
  const words = await page.$eval("#pair-words", (e) => e.textContent.replace(/\s+/g, " ").trim());
  await shot("pair-confirm-night");
  await page.click("#pair-confirm");
  const joining = await laptop.until("pairing", /^pairing Join (\S+ \S+ \S+) /);
  check(joining && joining[1] === words, "the terminal is asked to join, with the words the browser shows");
  check(await until(() => document.querySelector("#pair-waiting")), "the browser waits for the terminal's yes");
  await laptop.ask("join");
  check(await laptop.until("pairing", /^pairing Paired/), "the terminal pairs into the browser's group");
  check(await laptop.until("profiles", /^profiles Home$/), "and has the profile");
  check(await until(() => !document.querySelector("#pair-sheet")), "the sheet closes");

  // Another address for the synced profile, the fixture Navidrome's own beside the page's proxy of it, asks
  // who uses it: this browser only, and the terminals stay at theirs. Going back to theirs asks nothing.
  const id = JSON.parse(await ask("profiles")).list[0].id;
  const profileUrl = async () => JSON.parse(await ask("profile_form", id)).url;
  const saved = await profileUrl();
  const other = "http://localhost:4533";
  const typeAddress = async (to) => {
    await page.evaluate((id) => (location.hash = `#/settings/Servers/${encodeURIComponent(id)}`), id);
    await until(() => document.querySelector('[data-field="url"]')?.value);
    await page.click('[data-field="url"]', { count: 3 });
    await page.type('[data-field="url"]', to);
    await page.click("#profile-save");
  };
  await typeAddress(other);
  check(await until(() => document.querySelector("#confirm-other")), "another address asks who uses it");
  await shot("address-asked");
  await page.click("#confirm-other");
  check((await until(() => !document.querySelector("#profile-save"))) && (await profileUrl()) === other, "this device only keeps it here");
  check(await desk.until("address Home", new RegExp(`^address ${saved.replace(/[.]/g, "\\.")} `)), "the terminal stays at its own");
  await typeAddress(saved);
  check((await until(() => !document.querySelector("#profile-save"))) && (await profileUrl()) === saved, "back at the terminals' address, nothing is asked");

  // Sync this profile off asks about the other devices; keeping it there, it stays on the terminals.
  await page.evaluate((id) => (location.hash = `#/settings/Servers/${encodeURIComponent(id)}`), id);
  await until(() => document.querySelector("#sync-profile input"));
  await page.click("#sync-profile input");
  check(await until(() => document.querySelector("#confirm-other")), "Sync this profile off asks about the other devices");
  await page.click("#confirm-other");
  check(await until(() => !document.querySelector("#sync-profile input").checked), "keeping it there turns it off here");
  check(await desk.until("profiles", /^profiles Home$/), "the terminal keeps it");

  // Remove only Laptop, keeping Desk paired. Closing the prompt must do nothing.
  await page.evaluate(() => (location.hash = "#/devices"));
  const rowOf = (name) => [...document.querySelectorAll("#your-devices button.group-row")].find((r) => r.textContent.includes(name));
  const openRow = async (name) => {
    check(await until(rowOf, name), `${name} is listed with its rename dialog`);
    await (await page.evaluateHandle(rowOf, name)).click();
    await page.waitForSelector("dialog.menu input");
  };
  // Renamed, it goes by that name; left empty, by its own again.
  await openRow("Laptop");
  await page.keyboard.type("Lounge");
  await page.keyboard.press("Enter");
  await openRow("Lounge");
  check((await sync()).devices.some((d) => d.chosenName === "Lounge" && d.ownName === "Laptop"), "the chosen name stands beside its own");
  await shot("rename-laptop");
  await page.keyboard.press("Backspace");
  await page.keyboard.press("Enter");
  await openRow("Laptop");
  await page.click("dialog.menu .unpair");
  check(await until(() => document.querySelector("#confirm h2")?.textContent.includes("Laptop")), "the prompt names the selected laptop");
  await shot("unpair-laptop");
  await page.click("#confirm button:first-child");
  check((await sync()).devices.length === 2, "cancel keeps both devices paired");
  await openRow("Laptop");
  await page.click("dialog.menu .unpair");
  await page.waitForSelector("#confirm-yes");
  await page.click("#confirm-yes");
  check(await until(() => document.querySelectorAll("#your-devices .group-row .pencil").length === 2), "only the selected device disappears");
  check(await desk.until("devices", /^devices Chrome \([^)]+\):online$/), "the remaining terminal reconnects to the browser");
  check(await laptop.until("devices", /^devices\s*$/), "the removed terminal is alone");
  await shot("unpaired-laptop");

  // Reset pairing leaves the group: the terminals stop seeing the browser.
  await page.evaluate(() => (location.hash = "#/devices"));
  await until(() => document.querySelector("#reset-pairing"));
  await page.click("#reset-pairing");
  await until(() => document.querySelector("#confirm-yes"));
  await page.click("#confirm-yes");
  check(await desk.until("devices", /^devices (?!.*Chrome \([^)]+\):online)/), "after Reset pairing the terminal no longer sees the browser online");

  // The laptop pairs into the browser's new group and unpairs it: the browser says so over every page until
  // its × closes it, through a reload too, and closed it stays closed.
  const again = (await laptop.ask("code")).match(/^pairing Code (\S+)/) ?? (await laptop.until("pairing", /^pairing Code (\S+)/));
  await page.click("#pair-device");
  await until(() => document.querySelector("#paste-link"));
  await page.click("#paste-link");
  await page.type("#pair-link", again[1]);
  await page.click("#pair-take");
  await until(() => document.querySelector("#pair-confirm"));
  await page.click("#pair-confirm");
  await laptop.until("pairing", /^pairing Join /);
  await laptop.ask("join");
  check(await until(() => !document.querySelector("#pair-sheet")) && (await laptop.until("devices", /Chrome \([^)]+\):online/)), "the laptop pairs again");
  await page.evaluate(() => (location.hash = "#/home"));
  const browserId = (await laptop.ask("device-ids")).match(/([A-Za-z0-9_-]+) "Chrome \([^)]+\)"/)?.[1];
  check(browserId && (await laptop.ask(`unpair ${browserId}`)) === "unpair true", "the laptop unpairs the browser");
  const end = Date.now() + 30000;
  while ((await sync()).devices.length && Date.now() < end) await sleep(250);
  await sleep(1000);
  await shot("unpaired-1s");
  await sleep(6000);
  await shot("unpaired-7s");
  const notice = () => document.querySelector("#unpaired-notice")?.textContent.includes("Laptop unpaired this device.");
  check(await until(notice, undefined, 1000), "the browser still says the laptop unpaired it after a passing note's time");
  const removed = await sync();
  check(!removed.paired && removed.state === "Idle", "the removed browser no longer connects on its own");
  await page.setViewport({ width: 390, height: 844 });
  check(await until(() => {
    const title = document.querySelector("main h1")?.getBoundingClientRect();
    const notice = document.querySelector("#unpaired-notice")?.getBoundingClientRect();
    return title && notice && title.top >= notice.bottom;
  }), "the notice leaves the title visible on a phone");
  await shot("unpaired-phone");
  await page.setViewport({ width: 1280, height: 800 });
  await page.evaluate(() => (location.hash = "#/devices"));
  check(await until(() => document.querySelector("#not-paired")), "Your devices offers pairing again");
  await shot("unpaired-devices");
  // The last pairing ended on this browser. That result must not close the next sheet on opening.
  await page.click("#pair-device");
  check(await until(() => {
    const heading = document.querySelector("#pair-sheet h2");
    const box = heading?.getBoundingClientRect();
    return box && heading.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)) && document.querySelector("#pair-short");
  }), "the first tap reopens pairing above the notice");
  await shot("unpaired-reopen");
  await page.setViewport({ width: 320, height: 780 });
  check(await until(() => {
    const sheet = document.querySelector("#pair-sheet")?.getBoundingClientRect();
    const tabs = [...document.querySelectorAll("#pair-sheet [role=tab]")];
    return sheet && tabs.length === 2 && tabs.every((tab) => {
      const r = tab.getBoundingClientRect();
      return r.left >= sheet.left && r.right <= sheet.right;
    });
  }), "both ways to pair fit on a narrow phone");
  // A self-hosted HTTP page has no clipboard. The same link must still be available to copy.
  await page.evaluate(() => { Object.defineProperty(navigator, "clipboard", { value: undefined, configurable: true }); });
  const againShown = await sync();
  await page.click("#copy-link");
  check(await until((link) => document.querySelector("#pair-sheet input[readonly]")?.value === link, againShown.code), "the user can copy the link by hand");
  await page.keyboard.press("Escape");
  check(await until(() => !document.querySelector("#pair-sheet") && document.querySelector("#unpaired-notice")), "canceling keeps the notice");
  await page.setViewport({ width: 1280, height: 800 });
  await page.reload({ waitUntil: "load" });
  check(await until(notice, undefined, 60000), "a reload keeps it");
  await page.click("#unpaired-notice button");
  check(await until(() => !document.querySelector("#unpaired-notice")), "its × closes it");
  await shot("unpaired-closed");
  await page.reload({ waitUntil: "load" });
  check(await until(() => document.querySelector("#not-paired"), undefined, 60000), "still unpaired after a reload");
  await sleep(2000);
  check(!(await page.$("#unpaired-notice")) && (await sync()).unpairedBy === null, "closed, it stays closed after a reload");

  const [address, key] = (process.env.NORI_CHECK_PRIVATE ?? "").split(" ");
  if (key) {
    const cabin = new Terminal("Cabin");
    terminals.push(cabin);
    await cabin.ask(`server ${address}`);
    await cabin.ask(`add Home ${url.replace(/\/$/, "")} admin admin`);
    await cabin.ask(`auth-key ${key}`);
    check(await cabin.until("state", /Connected/), "a terminal starts a group on a server with an auth key");
    cabin.quit();
    await new Promise((gone) => cabin.proc.once("exit", gone));
    const fresh = await (await browser.createBrowserContext()).newPage();
    await fresh.setViewport({ width: 1280, height: 900 });
    fresh.on("pageerror", (e) => failures.push(String(e)));
    await fresh.goto(url, { waitUntil: "load" });
    await fresh.waitForSelector("#welcome", { timeout: 60000 });
    const there = (f, arg, timeout = 30000) => fresh.waitForFunction(f, { timeout, polling: 250 }, arg).then(() => true, () => false);
    const keep = async (name) => shots && (await fresh.screenshot({ path: join(shots, `${name}.png`) }));
    const type = async (field, text) => {
      await fresh.click(field, { count: 3 });
      await fresh.type(field, text);
      await fresh.keyboard.press("Enter");
    };
    await fresh.evaluate((s) => window.ask("sync_server", s), server);
    await fresh.click("#welcome-pair");
    check(await there(() => document.querySelector("#pair-short") && document.querySelector("#sync-address")), "the pairing sheet has the sync server under its code");
    await type("#sync-address", "my server");
    check(await there(() => document.querySelector("#sync-address-wrong")), "what is no address says so");
    await type("#sync-address", address);
    check(await there(() => document.querySelector("#pair-sheet")?.textContent.includes("Check the sync server’s auth key.")), "without the key it says the server is private");
    await type("#sync-auth-key", key.slice(0, -1));
    check(await there(() => document.querySelector("#sync-auth-key-wrong")), "a mistyped key says so");
    check(await there((typed) => document.querySelector("#sync-auth-key").value === typed, key.slice(0, -1)), "and stays to be corrected");
    await keep("auth-key-wrong");
    await type("#sync-auth-key", key.toLowerCase());
    check(await there(() => window.nori.page === "home", undefined, 60000), "with the key alone the browser opens the terminal's profile");
    check(await there(() => !document.querySelector("#pair-sheet")), "and the sheet closes");
    await fresh.evaluate(() => (location.hash = "#/devices"));
    check(await there((k) => document.querySelector("#sync-auth-key")?.value === k, key), "Your devices shows the key");
    await keep("auth-key-devices");
  }
} catch (e) {
  check(false, `the check ran to its end (${e.message})`);
} finally {
  terminals.forEach((t) => t.quit());
  await browser.close();
  rmSync(work, { recursive: true, force: true });
}
for (const l of logs) console.log(`     ${l}`);
console.log(`web sync check: ${failures.length ? `${failures.length} failed` : "passed"}`);
process.exit(failures.length ? 1 : 0);
