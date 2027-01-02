<script lang="ts">
  // The app signed in: the page, scrolling under the chrome. On a phone the chrome is one outlined pill at
  // the bottom, the mini player over the tabs (the tabs alone while nothing plays); on a wide screen an
  // outlined bar along the top and the player's along the bottom. The full player is a layer over them.
  // Home comes with the shell; the other pages and the full player load once the first page has drawn,
  // so the first paint carries only what it shows.
  import { untrack, type Component } from "svelte";
  import { drawn, library } from "../state/library.svelte";
  import { itemMenu } from "../state/menus";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";
  import { route } from "../state/route.svelte";
  import { sources } from "../state/sources.svelte";
  import { worn } from "../state/theme.svelte";
  import { ui } from "../state/ui.svelte";
  import { listenKeys, shortcuts } from "../state/shortcuts.svelte";
  import TopPill from "./TopPill.svelte";
  import TabBar from "./TabBar.svelte";
  import PlayerBar from "./PlayerBar.svelte";
  import MiniPlayer from "./MiniPlayer.svelte";
  import Sheet from "./Sheet.svelte";
  import SideSheet from "./SideSheet.svelte";
  import Popover from "./Popover.svelte";
  import Prompt from "./Prompt.svelte";
  import Confirm from "./Confirm.svelte";
  import JamCalls from "./JamCalls.svelte";
  import JoinJam from "./JoinJam.svelte";
  import PlaylistEditor from "./PlaylistEditor.svelte";
  import PlaylistPicker from "./PlaylistPicker.svelte";
  import Home from "../pages/Home.svelte";

  let { noticeHeight }: { noticeHeight: number } = $props();

  // Home is bundled above. Every other page is named after its route.
  const pages = import.meta.glob<{ default: Component<typeof pageProps> }>(["../pages/*.svelte", "!../pages/Home.svelte"]);
  const page = $derived.by(() => {
    const top = route.top;
    if (top !== "home-rows" && !/^[a-z]+$/.test(top)) return;
    const name = top === "home-rows" ? "HomeRows" : top[0].toUpperCase() + top.slice(1);
    return pages[`../pages/${name}.svelte`];
  });
  const nowPlaying = () => import("./NowPlaying.svelte");
  const keysSheet = () => import("./KeysSheet.svelte");
  listenKeys();
  const lyricsInfo = () => import("./LyricsInfo.svelte");
  const shareSheet = () => import("./ShareSheet.svelte");
  $effect(() => {
    if (remote.callsShown) remote.callSeen();
  });
  const jamSheet = () => import("./JamSheet.svelte");
  // Fetched while the browser is idle after the first page, so nothing waits for them later.
  void drawn.then(() => {
    const all = () => [...Object.values(pages), nowPlaying, lyricsInfo].forEach((f) => void f());
    if ("requestIdleCallback" in window) requestIdleCallback(all, { timeout: 3000 });
    else setTimeout(all, 300);
  });

  $effect(() => {
    void route.visit;
    untrack(() => ui.closeAll());
  });
  $effect(() => {
    void ui.profilesRev;
    void library.rev;
    return sources.refresh();
  });

  const playing = $derived(!!player.song);
  // A phone has no player to open while the host's queue is empty. The guest still needs a way out.
  const waiting = $derived(!playing && remote.jam?.guest);
  /** The side sheet is the sidebar at the window's edge, the page narrowing for it, rather than floating over it. */
  const docked = $derived(ui.wide && ui.docks && !!ui.side && !ui.full);
  let main = $state<HTMLElement>();
  // Floating over the page, the side sheet closes at a press on the page.
  const pressed = (e: PointerEvent) => {
    if (ui.side && !ui.docks && main?.contains(e.target as Node)) ui.side = null;
  };
  // Escape closes the side sheet, unless a menu, a dialog or a field is there to take it first.
  const escaped = (e: KeyboardEvent) => {
    if (e.key !== "Escape" || !ui.side || ui.full || ui.open || ui.modal) return;
    if ((e.target as HTMLElement).closest?.("dialog, input, textarea, select, [contenteditable]")) return;
    ui.side = null;
  };
  // A modal makes the rest of the document inert, including notice buttons.
  // Keep the notice in that dialog and above its scrolling or animated content.
  function showToast(node: HTMLElement) {
    const home = node.parentElement!;
    let dialog: HTMLDialogElement | null = null;
    // The message can wrap after a resize or be replaced without closing.
    const size = new ResizeObserver(([entry]) => {
      if (!dialog) return;
      // Keep an already visible action row in view when the notice grows.
      const actions = dialog.querySelector(":scope > .end, :scope > form.body > .end");
      const visible = actions && actions.getBoundingClientRect().bottom <= dialog.getBoundingClientRect().bottom;
      const height = entry.borderBoxSize[0].blockSize;
      dialog.style.setProperty("--notice-room", `calc(env(safe-area-inset-top) + ${height}px + 24px)`);
      if (visible) actions.scrollIntoView({ block: "nearest" });
    });
    const removed = new MutationObserver(() => {
      if (!node.isConnected) place();
    });
    function release() {
      size.disconnect();
      dialog?.style.removeProperty("--notice-room");
      removed.disconnect();
    }
    function place() {
      release();
      dialog = document.activeElement?.closest<HTMLDialogElement>("dialog:modal") ?? document.querySelector("dialog:modal");
      const host = dialog ?? home;
      if (node.parentElement !== host) host.append(node);
      node.showPopover?.();
      if (dialog) size.observe(node, { box: "border-box" });
      // Svelte can unmount a dialog without a close event.
      for (let parent = dialog?.parentElement; parent; parent = parent.parentElement) {
        removed.observe(parent, { childList: true });
      }
    }
    function toggled(event: Event) {
      if (event.target instanceof HTMLDialogElement) place();
    }
    place();
    document.addEventListener("toggle", toggled, true);
    return () => {
      document.removeEventListener("toggle", toggled, true);
      release();
      node.remove();
    };
  }
  /** The page's props, by its address. */
  const pageProps = $derived.by(() => {
    const a = route.arg;
    switch (route.top) {
      case "albums":
        return { sort: a };
      case "genre":
        return { name: a };
      case "decade":
        return { start: Number(a) };
      case "album":
      case "artist":
      case "folder":
        return { id: a, source: route.sub || undefined };
      case "playlist":
        return { id: a, source: route.sub && route.sub !== "~" ? route.sub : undefined, mixed: route.sub === "~" };
      default:
        return { id: a };
    }
  });
</script>

<!-- Every item's right click opens its menu, wherever it is drawn. -->
<svelte:window oncontextmenucapture={itemMenu} onpointerdown={pressed} onkeydowncapture={escaped} />

<div class="shell tinted recolors" class:docked style={ui.tint?.vars ?? worn.vars} style:--bar-h={ui.wide ? null : playing || waiting ? "132px" : "76px"}>
  <main id="main" bind:this={main} style:--top-h={noticeHeight ? `calc(var(--above-page) + ${noticeHeight + 12}px)` : null}>
    {#if page}
      {#await page() then m}<m.default {...pageProps} />{/await}
    {:else}<Home />{/if}
  </main>
  <div class="edge foot"></div>
  {#if ui.wide}
    <div class="edge head"></div>
    <TopPill />
    {#if ui.side && !ui.full}<SideSheet pane={ui.side} docked={ui.docks} />{/if}
    <PlayerBar />
  {:else}
    <div class="dock chrome" class:playing={playing || waiting}>
      {#if playing}
        <MiniPlayer /><hr />
      {:else if waiting}
        <div class="waiting-jam">
          <Icon name="community" />
          <span class="clip">{remote.jam?.host ? W.jamOf(remote.jam.host) : W.jam}</span>
          <button class="glyph" aria-label={W.jamLeave} data-hint onclick={() => void remote.leave()}><Icon name="log-out" /></button>
        </div>
        <hr />
      {/if}
      <TabBar />
    </div>
  {/if}
</div>
{#if ui.full && playing}{#await nowPlaying() then m}<m.default />{/await}{/if}
{#if ui.lyricsInfo}{#await lyricsInfo() then m}<m.default />{/await}{/if}
{#if ui.sharing}{#await shareSheet() then m}<m.default />{/await}{/if}
{#if ui.jam && (remote.jam?.hosting || remote.jam?.guest)}{#await jamSheet() then m}<m.default />{/await}{/if}
{#if !ui.wide}<Sheet />{/if}
{#if ui.open && (ui.wide || !ui.open.head)}<Popover />{/if}
{#if ui.prompt}<Prompt />{/if}
{#if ui.confirming}<Confirm />{/if}
{#if ui.joining}<JoinJam close={() => (ui.joining = false)} joined={() => ui.showQueue()} />{/if}
{#if shortcuts.open}{#await keysSheet() then m}<m.default />{/await}{/if}
{#if ui.editingPlaylist}<PlaylistEditor edit={ui.editingPlaylist} />{/if}
{#if ui.picking}<PlaylistPicker />{/if}
<JamCalls />
{#if ui.toast}<div class="toast" popover="manual" {@attach showToast} class:lifted={remote.asked.length > 0 && !ui.full} role="status">
    {ui.toast}{#if ui.toastAction}<button type="button" onclick={ui.toastAction.run}>{ui.toastAction.label}</button>{/if}
  </div>{/if}

<style>
  /* The season's colors, or those a page about one cover lends it (`ui.tint`): the page and the chrome
     cross-fade to them (`recolors`). */
  .shell {
    /* The standing notice can wrap. Keep page headings and sticky controls below it. */
    --above-page: var(--top-h);
    position: fixed;
    inset: 0;
    background: var(--page);
    color: var(--ink);
  }
  /* The desktop's gutter: 3.2 % of the page between 32 and 40 px, wider past a page 1520 px wide so what
     it holds is 1440 px at most; and the width of a pill as wide as the page. Both are measured on the window
     here, and on the page's column (`cqw`) inside it, which the sidebar narrows. */
  @media (min-width: 720px) {
    .shell {
      --gutter: max(clamp(32px, 3.2cqw, 40px), (100cqw - 1440px) / 2);
      --pill-w: min(1040px, calc(100cqw - 32px));
    }
  }
  /* The sidebar's room beside the page (`--sidebar-in`): the page's column narrows by it, and the pills, as wide
     as the page allows, stay centred on it. It slides on the column and on each pill, in step with the
     sidebar's own slide (`cubicOut`); the shell's own transition is its colors'. */
  .shell {
    --sidebar: 352px;
    --slide: 240ms cubic-bezier(0.33, 1, 0.68, 1);
  }
  .docked {
    --sidebar-in: var(--sidebar);
  }
  main,
  .edge,
  .shell > :global(#nav),
  .shell > :global(#bar) {
    transition: --sidebar-in var(--slide);
  }
  .shell > :global(#nav),
  .shell > :global(#bar) {
    --chrome-w: min(1040px, calc(100vw - var(--sidebar-in) - 32px));
    --chrome-x: calc((100vw - var(--sidebar-in) - var(--chrome-w)) / 2);
  }
  /* The page scrolls under the chrome, which floats over it: where the sidebar is open the page's column
     narrows, and its pages lay out by that column's width (`@container`). */
  main {
    position: fixed;
    inset: 0 var(--sidebar-in) 0 0;
    container-type: inline-size;
    overflow-y: auto;
    overscroll-behavior: contain;
  }
  /* The page thins out under the pills, as on Android and the desktop (its `fade_of`): whole 24 px before the
     pill's strip, most of it there where the strip begins, a trace left at the window's edge for the glass. */
  .edge {
    --strip: calc(var(--bar-h) - 12px + env(safe-area-inset-bottom));
    --toward: to bottom;
    position: fixed;
    left: 0;
    right: var(--sidebar-in);
    height: calc(var(--strip) + 24px);
    z-index: 20;
    pointer-events: none;
    background: linear-gradient(
      var(--toward),
      transparent,
      color-mix(in srgb, var(--page) 14%, transparent) 24px,
      color-mix(in srgb, var(--page) 38%, transparent) calc(24px + var(--strip) * 0.3),
      color-mix(in srgb, var(--page) 64%, transparent) calc(24px + var(--strip) * 0.6),
      color-mix(in srgb, var(--page) 84%, transparent) calc(24px + var(--strip) * 0.85),
      color-mix(in srgb, var(--page) 94%, transparent)
    );
  }
  .foot {
    bottom: 0;
  }
  .head {
    --strip: 66px;
    --toward: to top;
    top: 0;
  }
  @media (min-width: 720px) {
    .foot {
      --strip: 82px;
    }
  }
  /* Wide enough to float past the page column while the 8 px-inset mini cover lands on the 20 px gutter. */
  .dock {
    position: fixed;
    left: 12px;
    right: 12px;
    bottom: max(6px, env(safe-area-inset-bottom));
    z-index: 30;
    border-radius: 25px;
    overflow: hidden;
  }
  /* The mini player's cover is 8 px round and 8 px in: the outline is 16 px round. */
  .dock.playing {
    border-radius: 16px;
  }
  .waiting-jam {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 56px;
    padding: 0 8px 0 16px;
    font-weight: 600;
  }
  .waiting-jam .clip {
    flex: 1;
  }
  hr {
    margin: 0;
    border: 0;
    border-top: 1px solid color-mix(in srgb, var(--ink) 9%, transparent);
  }
  .toast {
    position: fixed;
    inset: auto;
    margin: 0;
    left: 50%;
    bottom: calc(var(--bar-h) + 12px);
    transform: translateX(-50%);
    background: var(--surface);
    color: var(--ink);
    border: var(--hairline) solid var(--hair);
    padding: 12px 18px;
    border-radius: 24px;
    font-size: 15px;
    z-index: 60;
    width: max-content;
    max-width: calc(100vw - 32px);
    overflow-wrap: anywhere;
    display: flex;
    align-items: center;
    gap: 12px;
    /* A status line only: taps pass through to whatever it covers, and only its own button takes them. */
    pointer-events: none;
  }
  /* Over who asks to join, or for a song (JamCalls). */
  :global(:not(dialog)) > .toast.lifted {
    bottom: calc(var(--bar-h) + 88px);
  }
  /* Leave the dialog's actions and the bottom sheet clear. */
  :global(dialog) > .toast {
    top: calc(env(safe-area-inset-top) + 12px);
    bottom: auto;
  }
  .toast button {
    font-weight: 600;
    font-size: 15px;
    pointer-events: auto;
  }
</style>
