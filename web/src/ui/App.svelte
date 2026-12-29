<script lang="ts">
  // Starting: a new build waiting takes over; one tab holds the databases; the profile signed in last
  // opens, or sign in. A page served by a Subsonic server, or whose host names one (`NORI_SERVER_URL`),
  // signs in to that server only; one served elsewhere asks for the server's address. An install with no
  // profile yet welcomes first (the core's `WelcomeFlow`): one source picked signs in on its own page,
  // several are listed, each with its own (a server's form, or a folder asked for); once its first profile
  // is in, it asks its questions over the app.
  // A host that only plays from a server has the welcome pick it (`NORI_SKIP_WELCOME`).
  // Pairing from the welcome brings another device's profiles: the one in use opens once sync brings it.
  // A nori link to a song, album or playlist (`/share`) opens on its page where the open profile's library
  // has it; else on a page that offers the installed app and the public link it carries.
  import { untrack } from "svelte";
  import { ask, playerUp, boot, endWhenLeft, facts, lastCrash, onMovedAway, onPlayerUp, onRestart, onUnopened, takeOver } from "../rpc";
  import { folder, pick } from "../state/folder.svelte";
  import { hostConfig, publicApp } from "../state/hostConfig.svelte";
  import { jamForHost, nativeJam, publicRelay } from "../state/jamLinks";
  import { handOver } from "../state/handover";
  import { i18n, refreshLanguage } from "../state/i18n.svelte";
  import { readMotion } from "./motion";
  import { covers } from "../state/covers.svelte";
  import { drawn, library, syncImports } from "../state/library.svelte";
  import { importClose } from "../state/imports.svelte";
  import { player } from "../state/player.svelte";
  import { refreshTheme } from "../state/theme.svelte";
  import { remote } from "../state/remote.svelte";
  import { ui } from "../state/ui.svelte";
  import { itemHref, route } from "../state/route.svelte";
  import { sync } from "../state/sync.svelte";
  import PublicEntry from "./PublicEntry.svelte";
  import PairDevice from "./PairDevice.svelte";
  import { W } from "../words";
  import Setup from "./Setup.svelte";
  import SyncUpgrade from "./SyncUpgrade.svelte";
  import AddProfile from "./AddProfile.svelte";
  import Confirm from "./Confirm.svelte";
  import ProfileMark from "./ProfileMark.svelte";
  import type { Profile, Profiles } from "../state/types";
  import Shell from "./Shell.svelte";
  import Icon from "./Icon.svelte";
  import QuickConnect from "./QuickConnect.svelte";
  import Welcome, { sourceWords } from "./Welcome.svelte";
  import Launch from "./Launch.svelte";
  import wordmark from "../../../docs/brand/nori-wordmark.svg?raw";

  let launching = $state(true);
  let phase = $state<"starting" | "login" | "elsewhere" | "in" | "inviteError" | "shared">("starting");
  /** What a nori link opened here names, when no library open here holds it: its name, the public link it
   * carries, the app's own link to it, and whether a profile is open (which then is said not to hold it). */
  let shared = $state.raw<{ name: string; public: string | null; app: string; signedIn: boolean } | null>(null);
  let failed = $state("");
  let busy = $state(false);
  /** The server is known, its address not asked for: the host's (`NORI_SERVER_URL`), or the page's own. */
  let known = $state(false);
  // Keep the credentials of two different servers separate as the user goes back and forth.
  let subsonic = $state({ url: "", user: "admin", password: "admin" });
  let jellyfin = $state({ url: "", user: "", password: "" });
  let quick = $state(false);
  /** The install has no profile yet (`first_run`). */
  let first = $state(false);
  /** Where the first run's welcome is (`welcome`): its page, the sources picked by id, and what is due. */
  let welcome = $state.raw({ sources: [] as string[], page: "picking", picked: [] as string[], added: [] as string[], then: "nothing" });
  /** Several sources picked: the one whose sign-in shows over their list, null for the list. */
  let connecting = $state<string | null>(null);
  const several = $derived(first && welcome.page === "signingIn" && welcome.picked.length > 1);
  /** What the sign-in page adds: the source picked, or chosen from the list, or else a server. */
  const gateKind = $derived(several ? connecting : first && welcome.picked.length === 1 ? welcome.picked[0] : hostConfig.serverKind);
  const form = $derived(gateKind === "jellyfin" ? jellyfin : subsonic);
  /** The first run's questions while they show (`setup_steps`). */
  let setup = $state.raw<{ step: string; answers: string[] }[] | null>(null);

  /** Longest a start waits for a new build to arrive, ms: on a slow network the page starts as it is. */
  const UPDATE_WAIT_MS = 8000;
  /** Longest a start waits to learn whether there is one, and for the host's settings where a profile is
   * signed in, ms. */
  const UPDATE_CHECK_MS = 1500;

  /** Whether `worker`, installing or waiting, is ready to take over within the wait. */
  function installed(worker: ServiceWorker): Promise<boolean> {
    if (worker.state === "installed") return Promise.resolve(true);
    return new Promise((done) => {
      setTimeout(() => done(false), UPDATE_WAIT_MS);
      worker.addEventListener("statechange", () => {
        if (worker.state === "installed") done(true);
        if (worker.state === "redundant") done(false);
      });
    });
  }

  function registerWorker() {
    // Refused for a certificate the browser was told to accept, or a proxy's sign-in page in its place:
    // nori runs without it.
    return navigator.serviceWorker
      .register("sw.js", { updateViaCache: "none" })
      .then((reg) => ((facts.serviceWorker = true), reg))
      .catch((e) => void console.warn("No service worker", e));
  }

  /** Looks for a new build on every controlled start: one that arrives takes over and the page loads again, so
   * nothing old ever runs beside what is new. True then. */
  async function updated(): Promise<boolean> {
    // One limit over registering and the check: registering waits behind the last start's own check, which a
    // host that does not answer holds for a minute.
    const late = new Promise<void>((r) => setTimeout(r, UPDATE_CHECK_MS));
    const reg = await Promise.race([registerWorker(), late]);
    if (!reg) return false;
    // Offline the running build goes on, and on a network that drops the check: a build found later takes over
    // at the next start.
    if (!reg.waiting) await Promise.race([reg.update().catch(() => {}), late]);
    const next = reg.installing ?? reg.waiting;
    if (!next || !(await installed(next))) return false;
    const taken = new Promise((r) => navigator.serviceWorker.addEventListener("controllerchange", r, { once: true }));
    next.postMessage("take over");
    if (!(await Promise.race([taken.then(() => true), new Promise<boolean>((r) => setTimeout(() => r(false), UPDATE_WAIT_MS))]))) return false;
    location.reload();
    return true;
  }

  /** What repairing the damaged databases did as they opened (the core's `Repair`): over every page until
   * the user closes it. */
  let repaired = $state.raw<{ lost: string[]; saved: boolean } | null>(null);
  let noticeHeight = $state(48);

  function repairClosed() {
    repaired = null;
    void ask("repair_said");
  }

  /** Reads the repair again: as the app opens, and once a profile's core did, which may have repaired. */
  async function repairAsked() {
    const repair = await ask<string | null>("repair");
    if (repair) repaired = JSON.parse(repair);
  }
  // Another profile opened, or another worker took the session over: its databases opened there, and
  // may have been repaired as they did.
  onPlayerUp(() => void repairAsked());
  onRestart(() => void repairAsked());
  // The worker crashed and another took over: its report, a new issue on GitHub, offered once.
  onRestart((crash) => crash && ui.offer(W.crashClosed, W.crashReport, () => void reportCrash(lastCrash)));
  /** Opens the report of `crash` in a new tab, opened at the click so the browser lets it through. */
  async function reportCrash(crash: string) {
    const tab = window.open("about:blank", "_blank");
    if (!tab) return;
    tab.opener = null;
    tab.location.href = await ask<string>("crash_issue_link", navigator.userAgent, crash);
  }
  $effect(() => {
    if (library.opened > 0) void repairAsked();
  });
  // Another worker took over: the unpaired notice as its sync has it.
  onRestart(() => void sync.read().catch(() => {}));
  $effect(() => {
    if (library.opened > 0 && !document.hidden) void syncImports();
  });
  $effect(() => {
    if (covers.tries) untrack(() => player.coversAgain());
  });
  // An import's matches are the last profile's songs: it ends.
  $effect(() => {
    if (library.opened > 0) importClose();
  });

  function enter() {
    phase = "in";
    // A profile came to be open (at start, signed in, or opened again after it did not): the one step
    // that drops what the page kept of another's, as every switch does.
    remote.switched();
    void repairAsked();
    // Where sync stands from the start: another device having unpaired this browser stands over every page
    // until closed.
    void sync.read().then(() => sync.askMoved()).catch(() => {});
    void folder.opened();
    // The player module once the first page shows, so Play never waits for it.
    void drawn.then(() => player.startSoon());
  }

  // The profile did not open in the player's worker as it took over: said in the pages' place, and Try
  // Again asks that worker.
  onUnopened((err) => ui.notOpened(err));

  /** The saved profiles while the one in use doesn't open, read again whenever another doesn't. */
  let gateProfiles = $state.raw<Profile[]>([]);
  let gateAdding = $state(false);
  async function gateRead() {
    const p = JSON.parse(await ask<string>("profiles")) as Profiles;
    // The one that didn't open is listed even as a group's member: it is the one to remove.
    gateProfiles = p.list.some((s) => s.on) ? p.list : [...p.saved.filter((s) => s.on), ...p.list];
  }
  $effect(() => {
    if (ui.unopened) void gateRead();
  });
  const gateName = (p: Profile) => p.label || W.provider(p.kind);
  const gateLine = (p: Profile) => (p.kind === "group" ? W.membersLine(p.members) : p.elsewhere ? W.libraryElsewhere : p.user);

  /** Another saved profile opened from the gate: the pages show, as at a start; one that doesn't open says so. */
  async function openOther(p: Profile) {
    busy = true;
    try {
      if (await ui.opening(() => ask("profile_open", p.id))) enter();
    } finally {
      busy = false;
    }
  }

  /** The profile that doesn't open removed, once asked: the next one opens, or with none left, sign-in. */
  async function removeUnopened(p: Profile) {
    if (!(await ui.confirm(W.removeProfileTitle(gateName(p)), W.removeProfileLine, W.remove))) return;
    busy = true;
    try {
      let left = "";
      const opened = await ui.opening(async () => (left = await ask<string>("profile_remove", p.id)));
      if (left === "None") signedOut();
      else if (opened) enter();
    } catch {
      // Couldn't be written: nothing changed.
      ui.say(W.profilesUnsaved);
    } finally {
      busy = false;
      // A removal that failed over its rows has still taken the profile off the list.
      if (ui.unopened) void gateRead();
    }
  }

  /** The profile in use opened again after it did not: the pages show, as at a start; with none in use
   * any more, sign-in. */
  async function retryOpen() {
    busy = true;
    try {
      let saved = false;
      if (!(await ui.opening(async () => (saved = await ask<boolean>("resume"))))) return;
      if (saved) enter();
      else signedOut();
    } finally {
      busy = false;
    }
  }

  /** No profile is in use: the page starts again, at sign-in. */
  function signedOut() {
    location.hash = "";
    location.reload();
  }

  async function signIn(e: SubmitEvent) {
    e.preventDefault();
    const kind = gateKind ?? hostConfig.serverKind;
    if (kind === "jellyfin" && !form.user.trim() && !form.password) return void (quick = true);
    const t0 = performance.now();
    busy = true;
    failed = "";
    try {
      await ask("login", form.url.trim().replace(/\/$/, ""), form.user.trim(), form.password, kind);
      facts.loginMs = Math.round(performance.now() - t0);
      await addedSource(kind);
    } catch (err) {
      failed = W.signInFailed(err);
    }
    busy = false;
  }

  /** Asks for a folder and adds its profile; closed without one, its page offers it again. */
  async function local() {
    const picked = await pick().catch(() => null);
    if (!picked) return;
    busy = true;
    failed = "";
    try {
      await folder.add(picked);
      await addedSource("local");
    } catch (err) {
      failed = String((err as Error).message ?? err);
    }
    busy = false;
  }

  /** The first run's questions, unless the host skips them (`NORI_SKIP_SETUP`): their settings stay as they
   * are. A question whose settings the host set (`NORI_SETTINGS`) goes unasked. */
  async function questions() {
    if (hostConfig.skipSetup) return;
    const steps = JSON.parse(await ask<string>("setup_steps", hostConfig.settings.map(([name]) => name).join(","))) as { step: string; answers: string[] }[];
    if (steps.length) setup = steps;
  }

  /** The settings the host sets in a browser's first run (`NORI_SETTINGS`), each as Settings changes it. */
  async function hostSettings() {
    for (const [name, value] of hostConfig.settings) {
      if (!(await ask<boolean>("setting", name, value))) console.warn(`NORI_SETTINGS: no setting ${name}=${value}`);
    }
  }

  /** A profile of `source` is in: the app opens, its questions over it once the welcome is done; with
   * several sources the list shows again until Continue. */
  async function addedSource(source: string) {
    quick = false;
    if (first) {
      const w = await welcomeOn({ kind: "added", source });
      if (w.then !== "questions" && several) {
        connecting = null;
        return;
      }
      if (w.then === "questions") await questions();
    }
    enter();
  }

  /** The welcome's Continue: local files picked alone ask for their folder at once, in the same press. */
  async function welcomeNext() {
    const w = await welcomeOn({ kind: "continue" });
    if (w.page === "signingIn" && w.picked.length === 1 && w.picked[0] === "local") await local();
  }

  /** Several sources' list: Continue, once one is in. */
  async function signedIns() {
    if ((await welcomeOn({ kind: "continue" })).then === "questions") await questions();
    enter();
  }

  /** Back from a sign-in: to the list of several, else to the sources. */
  function back() {
    failed = "";
    if (several) connecting = null;
    else void welcomeOn({ kind: "back" });
  }

  function showGuest() {
    enter();
    ui.showQueue();
  }

  /** Only the relay advertised by this web host may connect automatically from a link. */
  async function openJam(link: string, server: string) {
    if (phase === "login") {
      phase = "starting";
      if (sync.pairing) {
        sync.pairing = false;
        await sync.act("sync_cancel");
      }
    }
    if (!jamForHost(link, server, publicApp)) {
      failed = W.jamFailed({ kind: "invalidInvite" }, true);
    } else {
      try {
        // The installed app joins in this page's place; this page joins when the app did not take the link.
        if (publicApp) await handOver(nativeJam(link));
        const result = await remote.join(link, "");
        if (result === "joined") return showGuest();
        failed = result === "own" ? W.jamOwn : W.jamEnded;
      } catch (e) {
        failed = W.jamFailed(e, true);
      }
    }
    phase = "inviteError";
  }

  /** Whether this tab is a visitor's, who has no profile in use and plays what a shared link carries: loaded
   * again it stays one, and a new tab starts at the sign-in. */
  const visiting = {
    get now() {
      try {
        return sessionStorage.getItem("nori-visiting") === "1";
      } catch {
        return false;
      }
    },
    set now(on: boolean) {
      try {
        if (on) sessionStorage.setItem("nori-visiting", "1");
        else sessionStorage.removeItem("nori-visiting");
      } catch {
        // A private window may have no session storage: loaded again, it asks to sign in.
      }
    },
  };

  /** Nori link `link` opened, which the installed app takes as `app`: with its item in the open profile's
   * library, or played from its public link, the player opens on its page (false); else the page that offers nori and the public link
   * shows in the player's place (true). */
  async function openShared(link: string, app: string, signedIn: boolean): Promise<boolean> {
    type At = { at: "here"; kind: string; id: string; source: string | null } | { at: "elsewhere"; name: string; public: string | null };
    const at = JSON.parse((await ask<string | null>("shared_at", link)) ?? "null") as At | null;
    if (!at) return false;
    if (at.at === "here") {
      history.replaceState(null, "", "/" + itemHref(at.kind === "Playlist" ? "playlist" : "album", at.id, { source: at.source }));
      route.read();
      return false;
    }
    shared = { name: at.name, public: at.public, app, signedIn };
    phase = "shared";
    return true;
  }

  async function start() {
    if (!window.isSecureContext) {
      // Web Locks are unavailable, so we can't start the core to resolve the language.
      const locale = new Intl.Locale(navigator.language);
      const tag = locale.language === "zh" ? `zh-${locale.maximize().script}` : locale.language;
      await i18n.apply({ tag, plurals: [] });
      failed = W.httpsRequired;
      return;
    }

    // Asked beside the check for a new build, so a host that does not answer is waited for once, not twice.
    const configReady = hostConfig.load();
    const configLate = new Promise<boolean>((r) => setTimeout(r, UPDATE_CHECK_MS, false));
    const controller = navigator.serviceWorker?.controller;
    if (controller && await updated()) return;
    player.listen();
    remote.follow();
    sync.follow((open) => void synced(open).catch(() => {}));
    endWhenLeft(() => !!(remote.jam?.hosting || remote.jam?.guest || (sync.view?.paired && sync.view.on)));
    onMovedAway(() => {
      facts.movedAway = true;
      phase = "elsewhere";
    });
    // On a first visit or forced reload there's no running build to replace. Let the core download
    // before installing the offline copy, which fetches the same files and the entire player.
    const started = await boot().finally(() => {
      if (!controller && "serviceWorker" in navigator) {
        void registerWorker().then((reg) => {
          if (reg?.active && !reg.installing && !reg.waiting) void reg.update().catch(() => {});
        });
      }
    });
    if (!started) {
      facts.elsewhere = true;
      phase = "elsewhere";
      return;
    }
    if (facts.stored === false) {
      ui.say(W.storesNothing, 10_000);
      // The one worker holds all there is: moved to later, the player would start signed out.
      await playerUp().catch(() => {});
    }
    const invitation = location.pathname === "/jam" ? location.href : null;
    const sharedLink = location.pathname === "/share" ? location.href : null;
    if (invitation || sharedLink) history.replaceState(null, "", "/");
    if (publicApp && await ask<boolean>("first_run")) {
      let remembered = false;
      try {
        remembered = !!localStorage.getItem("nori-theme");
      } catch {
        // A private window may have no persistent storage.
      }
      if (!remembered) await ask("setting", "theme", "DARK");
    }
    void refreshTheme();
    // Before any page: a count's words take the language's plural rule, and what moves the core's timings.
    await Promise.all([refreshLanguage(), readMotion().catch(() => {})]);
    await repairAsked();
    // Signed in here before, nori opens though its host does not answer, as on another network.
    // An invitation needs to know the host's relay.
    const before = !invitation && (JSON.parse(await ask<string>("profiles")) as Profiles).saved.length > 0;
    const told = await Promise.race([configReady.then(() => true), ...(before ? [configLate] : [])]);
    if (hostConfig.syncServer) await ask("sync_default", hostConfig.syncServer);
    if (!told) void configReady.then(() => hostConfig.syncServer && ask("sync_default", hostConfig.syncServer)).catch(() => {});
    const relay = publicApp ? publicRelay : hostConfig.syncServer;
    if (invitation && relay) return openJam(invitation, relay);
    let saved = false;
    // A visit lasts as long as its tab, and another link starts another.
    if (sharedLink || !visiting.now) await ask("visit_over");
    const opened = await ui.opening(async () => (saved = await ask<boolean>("resume")));
    const sharedApp = sharedLink && opened ? await ask<string | null>("shared_app", sharedLink) : null;
    if (sharedLink && sharedApp) {
      // The link asks for nori: the installed app gets it first, this player when the app did not take it.
      await handOver(sharedApp);
      const visits = !saved && await ask<boolean>("visit", sharedLink);
      if (await openShared(sharedLink, sharedApp, saved)) {
        if (visits) await ask("visit_over");
        return;
      }
      visiting.now = visits;
      saved ||= visits;
    }
    if (!opened) {
      // The profile in use did not open: why, with Try Again, in the pages' place.
      phase = "in";
    } else if (saved) enter();
    else if (publicApp) phase = "login";
    else {
      const hosted = hostConfig.serverKind === "jellyfin" ? jellyfin : subsonic;
      if (hostConfig.server) hosted.url = hostConfig.server;
      else if (hostConfig.serverKind === "subsonic" && await isServer(location.origin)) hosted.url = location.origin;
      known = !!hosted.url;
      first = await ask<boolean>("first_run");
      if (first) await hostSettings();
      const auto = hostConfig.autoLogin;
      const autoUrl = (auto?.url || hosted.url).replace(/\/$/, "");
      if (first && auto && autoUrl) {
        try {
          await ask("login", autoUrl, auto.user, auto.password, hostConfig.serverKind);
          enter();
          return;
        } catch (err) {
          failed = W.signInFailed(err);
          hosted.url = autoUrl;
          hosted.user = auto.user;
          hosted.password = "";
          first = false;
        }
      }
      if (first) await welcomeOn({ kind: "read" });
      // A host that only plays from a server (`NORI_SKIP_WELCOME`) has it picked, on to its sign-in.
      if (first && hostConfig.skipWelcome) {
        await welcomeOn({ kind: "toggled", source: hostConfig.serverKind });
        await welcomeOn({ kind: "continue" });
      }
      phase = "login";
    }
  }

  /** Sync changed the saved profiles; `open`: the one in use changed, or another took its place. It opens
   * (in place of the welcome on a new browser); with none left, the next start signs in. */
  async function synced(open: boolean) {
    if (!open) return;
    if (!(await ask<boolean>("resume"))) {
      location.hash = "";
      return location.reload();
    }
    if (phase === "in") remote.switched();
    else enter();
  }

  /** Tells the welcome what happened (`{ kind, source }`) and shows where it is now. */
  async function welcomeOn(said: { kind: string; source?: string }) {
    welcome = JSON.parse(await ask<string>("welcome", JSON.stringify(said)));
    return welcome;
  }

  /** Whether `at` answers as a Subsonic server: any answer of its API, signed in or not. */
  async function isServer(at: string): Promise<boolean> {
    try {
      const answer = await fetch(`${at}/rest/ping?f=json`, { signal: AbortSignal.timeout(5000) });
      return "subsonic-response" in ((await answer.json()) as object);
    } catch {
      return false;
    }
  }

  void start().catch((err) => {
    console.error("Could not start nori", err);
    failed = W.startupFailed;
  });
</script>

{#if phase === "in" && ui.unopened}
  <div class="gate" id="profile-unopened">
    <h1>{ui.unopened.name}</h1>
    {#if ui.unopened.reason}<p class="quiet-line">{ui.unopened.reason}</p>{/if}
    <button class="pill" id="profile-retry" disabled={busy} onclick={() => void retryOpen()}>{W.tryAgain}</button>
    <!-- The saved profiles: this one too, so the list is the one the user knows, to remove; any other opens. -->
    <div class="group-label">{W.profiles}</div>
    <div class="group" id="gate-profiles">
      {#each gateProfiles as p (p.id)}
        <div class="group-row profile" data-profile={p.id}>
          <ProfileMark icon={p.icon} letter={p.letter} kind={p.kind} picture={p.picture} />
          <button class="opens" disabled={p.on || busy} onclick={() => void openOther(p)}><span class="words"><span>{gateName(p)}</span>{#if gateLine(p)}<span class="sub">{gateLine(p)}</span>{/if}</span></button>
          {#if p.on}
            <span class="in-use" data-hint aria-label={W.inUse}><Icon name="check" /></span>
            <button class="text-action" id="profile-remove" disabled={busy} onclick={() => void removeUnopened(p)}>{W.remove}</button>
          {/if}
        </div>
      {/each}
      <button class="group-row" id="gate-add-profile" onclick={() => (gateAdding = true)}><Icon name="plus" /><span class="words">{W.addProfile}</span></button>
    </div>
  </div>
  {#if gateAdding}<AddProfile close={() => (gateAdding = false)} added={() => ((gateAdding = false), (ui.unopened = null), enter())} />{/if}
  {#if ui.confirming}<Confirm />{/if}
{:else if phase === "in"}
  <Shell noticeHeight={repaired || sync.view?.unpairedBy ? noticeHeight : 0} />
  {#if setup}<Setup steps={setup} end={() => (setup = null)} />{/if}
{:else if phase === "login" && publicApp}
  <PublicEntry {busy} {failed} {local} added={enter} joined={showGuest} pasteJam={(link) => void openJam(link, publicRelay)} />
{:else if phase === "login" && first && welcome.page === "picking"}
  <Welcome sources={welcome.sources} picked={welcome.picked} toggle={(source) => void welcomeOn({ kind: "toggled", source })} next={() => void welcomeNext()} pair={() => (sync.pairing = true)} />
{:else if phase === "login" && several && connecting === null}
  <div class="gate" id="sign-ins">
    <h1>{W.welcomeSignIn}</h1>
    <div class="group">
      {#each welcome.picked.filter((id) => id in sourceWords) as id (id)}
        {@const s = sourceWords[id]}
        {@const done = welcome.added.includes(id)}
        <button class="group-row" data-kind={id} disabled={done} onclick={() => (connecting = id)}>
          <Icon name={s.icon} /><span class="words"><span>{s.name}</span><span class="sub">{s.about}</span></span>
          {#if done}<span class="added"><Icon name="check" /></span>{:else}<span class="connect">{W.welcomeConnect}</span>{/if}
        </button>
      {/each}
    </div>
    <button class="pill" id="welcome-done" disabled={!welcome.added.length} onclick={() => void signedIns()}>{W.continueOn}</button>
    {#if !welcome.added.length}<button type="button" class="text-action" onclick={() => void welcomeOn({ kind: "back" })}>{W.back}</button>{/if}
  </div>
{:else if phase === "login" && gateKind === "local"}
  <div class="gate" id="local-gate">
    <h1>{W.local}</h1>
    <button class="pill" id="choose-folder" disabled={busy} onclick={() => void local()}>{busy ? W.readingFolder : W.chooseFolder}</button>
    {#if failed}<p class="error">{failed}</p>{/if}
    {#if first}<button type="button" class="text-action" onclick={back}>{W.back}</button>{/if}
  </div>
{:else if phase === "login" && quick}
  <div class="gate"><QuickConnect url={jellyfin.url.trim().replace(/\/$/, "")} done={() => void addedSource("jellyfin")} back={() => (quick = false)} /></div>
{:else if phase === "login"}
  <form id="login" class="gate" onsubmit={signIn}>
    <h1>{W.provider(gateKind ?? hostConfig.serverKind)}</h1>
    {#if gateKind === "jellyfin"}<p class="quiet-line">{W.jellyfinHint}</p>{/if}
    {#if !known || gateKind !== hostConfig.serverKind}<input class="field" bind:value={form.url} aria-label={W.server} placeholder={W.server} autocomplete="url" />{/if}
    <input class="field" bind:value={form.user} aria-label={W.user} placeholder={W.user} autocomplete="username" />
    <input class="field" type="password" bind:value={form.password} aria-label={W.password} placeholder={W.password} autocomplete="current-password" />
    <button class="pill" disabled={busy || (gateKind === "jellyfin" && (!jellyfin.url.trim() || (!jellyfin.user.trim() && !!jellyfin.password)))}>{busy ? W.signingIn : W.signIn}</button>
    {#if failed}<p class="error">{failed}</p>{/if}
    {#if first && !hostConfig.skipWelcome}<button type="button" class="text-action" onclick={back}>{W.back}</button>{/if}
  </form>
{:else if phase === "inviteError"}
  <div class="gate">
    <p class="error" role="alert">{failed}</p>
    <a class="pill" href="/">{W.back}</a>
  </div>
{:else if phase === "shared" && shared}
  <div class="gate" id="shared">
    <h1>{shared.name}</h1>
    {#if shared.signedIn}<p class="quiet-line">{W.sharedElsewhere(shared.name)}</p>{/if}
    <a class="pill" id="shared-app" href={shared.app}>{W.openInNori}</a>
    {#if shared.public}<a class="pill quiet" id="shared-public" href={shared.public} rel="noreferrer">{W.playInBrowser}</a>{/if}
    <p class="quiet-line">{W.getNori()[0]}<a href="https://nori.fm">nori.fm</a>{W.getNori()[1]}</p>
    <a class="text-action" href="/">{W.back}</a>
  </div>
{:else if phase === "elsewhere"}
  <div class="gate">
    <h1>{W.elsewhere}</h1>
    <button class="pill" id="use-here" onclick={() => void takeOver()}>{W.useHere}</button>
  </div>
{:else if !launching || failed}
  <div class="starting" role="status">
    <div class="wordmark">
      {@html wordmark}
      {#if failed}<p class="error">{failed}</p>{/if}
    </div>
  </div>
{/if}
{#if launching}
  <Launch ready={phase !== "starting" || !!failed} done={() => (launching = false)} />
{/if}
{#if repaired}
  <div class="standing" bind:offsetHeight={noticeHeight} class:under-bar={phase === "in"} role="status">
    <span>{W.repaired(repaired)}</span>
    <button class="glyph quiet" aria-label={W.close} data-hint onclick={repairClosed}><Icon name="xmark" /></button>
  </div>
{:else if phase === "in" && sync.view?.unpairedBy}
  <div class="standing under-bar" bind:offsetHeight={noticeHeight} role="status" id="unpaired-notice">
    <span>{W.syncEvent({ kind: "Unpaired", name: sync.view.unpairedBy })}</span>
    <button class="glyph quiet" aria-label={W.close} data-hint onclick={() => void sync.unpairedSeen()}><Icon name="xmark" /></button>
  </div>
{/if}
{#if sync.pairing && (phase === "in" || phase === "login")}<PairDevice showSteps={publicApp && phase === "login"} />{/if}
<!-- The first run asks to pair by itself. -->
{#if sync.moved && phase === "in" && !setup}<SyncUpgrade />{/if}

<style>
  /* The wordmark in the page's ink, centered in the window; a failure to start said under it
     without moving it. */
  .starting {
    color: var(--ink);
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    padding: 0 var(--gutter);
    text-align: center;
  }
  .wordmark {
    position: relative;
  }
  .wordmark :global(svg) {
    display: block;
    width: min(220px, 60vw);
    height: auto;
  }
  .starting .error {
    position: absolute;
    top: calc(100% + 24px);
    left: 50%;
    width: max-content;
    max-width: calc(100vw - 2 * var(--gutter));
    transform: translateX(-50%);
  }
  .gate {
    max-width: 360px;
    margin: 18vh auto 0;
    padding: 0 var(--gutter);
    display: flex;
    flex-direction: column;
    gap: 10px;
    text-align: center;
  }
  h1 {
    font-size: 40px;
    line-height: 46px;
    font-weight: 700;
  }
  form h1,
  #local-gate h1,
  #sign-ins h1,
  #shared h1 {
    margin-bottom: 12px;
  }
  .pill {
    margin-top: 8px;
    min-height: 40px;
  }
  .gate .group {
    text-align: start;
  }
  .quiet-line {
    color: var(--ink2);
  }
  /* The gate's profiles, as Settings lists them: a row's mark, its words, the check and Remove on the one in
     use; a click on its words opens another. */
  .profile {
    padding-top: 10px;
    padding-bottom: 10px;
    padding-right: 4px;
  }
  .profile::after {
    left: 68px;
  }
  .profile:has(.opens:hover:enabled) {
    background: var(--hover);
  }
  .profile:has(.opens:active:enabled) {
    background: var(--press);
  }
  .opens {
    flex: 1;
    min-width: 0;
    display: flex;
    text-align: left;
  }
  .opens:disabled {
    opacity: 1;
  }
  .in-use {
    display: grid;
    color: var(--accent);
  }
  .in-use :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .connect {
    font-size: 14px;
    font-weight: 600;
  }
  .added {
    color: var(--accent);
  }
  /* The standing notice: at the top over every page, under the top bar while it shows, whole; the passing
     note keeps to the bottom. */
  .standing {
    position: fixed;
    top: calc(20px + env(safe-area-inset-top));
    left: 50%;
    transform: translateX(-50%);
    width: max-content;
    max-width: min(560px, calc(100vw - 32px));
    min-height: 48px;
    display: flex;
    align-items: center;
    padding: 0 4px 0 18px;
    background: var(--surface);
    color: var(--ink);
    border: var(--hairline) solid var(--hair);
    border-radius: 24px;
    font-size: 15px;
    z-index: 80;
  }
  .standing.under-bar {
    top: var(--top-h);
    /* Above the page, under the player and any dialog opened from it. */
    z-index: 35;
  }
  .standing span {
    padding: 10px 0;
    overflow-wrap: anywhere;
  }
</style>
