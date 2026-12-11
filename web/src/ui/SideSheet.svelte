<script lang="ts">
  // The devices, the lyrics or the queue under their tabs beside the pages on a wide screen, as the desktop's.
  // Docked, it is the sidebar at the window's right edge, from top to bottom, that the page's column narrows
  // for and the pills slide aside for (the shell). In a window too narrow for that it floats over the page as
  // a sheet between the pills. Its tab pressed again closes it.
  import { cubicOut } from "svelte/easing";
  import { fly } from "svelte/transition";
  import { ui, type Pane } from "../state/ui.svelte";
  import PanelTabs from "./PanelTabs.svelte";

  let { pane, docked }: { pane: Pane; docked: boolean } = $props();
  // Apart from the first paint; the shell fetches it with the full player, once idle.
  const paneView = () => import("./PaneView.svelte");
  const still = () => document.documentElement.classList.contains("still");
  const time = () => (still() ? 0 : 240);
  // The sidebar slides in from the window's edge as the page's column and the pills make room. It leaves on their
  // own clock, `--sidebar-in` sliding back to nothing (the style below), held until then; an outro starts a
  // frame behind them.
  const leave = (node: Element) => (docked ? { duration: time() } : fly(node, { x: 24, duration: time(), easing: cubicOut }));
</script>

<aside class="side-sheet tinted" class:sidebar={docked} id="side" in:fly={docked ? { x: 352, opacity: 1, duration: time(), easing: cubicOut } : { x: 24, duration: time(), easing: cubicOut }} out:leave>
  <div class="tabs"><PanelTabs current={pane} pick={(p) => ui.show(p)} /></div>
  <div class="body {pane}">{#await paneView() then m}<m.default {pane} look="side" />{/await}</div>
</aside>

<style>
  .side-sheet {
    position: fixed;
    right: 16px;
    top: 68px;
    bottom: 84px;
    width: 320px;
    z-index: 25;
    display: flex;
    flex-direction: column;
    border-radius: 22px;
    border: 1px solid var(--outline);
    background: var(--page);
    overflow: hidden;
  }
  /* Centered: at the left they stood beside an empty band. */
  .tabs {
    display: flex;
    justify-content: center;
    padding: 10px 10px 0;
    height: 56px;
    flex: none;
  }
  .body {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow-y: auto;
    scrollbar-width: none;
  }
  .body.queue,
  .body.devices {
    padding: 0 12px;
  }
  /* The sidebar: on the page's paper, a hairline its edge. */
  .sidebar {
    top: 0;
    right: 0;
    bottom: 0;
    width: var(--sidebar);
    border: none;
    border-left: 1px solid var(--outline);
    border-radius: 0;
    transform: translateX(calc(var(--sidebar) - var(--sidebar-in)));
    transition: --sidebar-in 240ms cubic-bezier(0.33, 1, 0.68, 1);
  }
  /* Its tabs level with the top pill's. */
  .sidebar .tabs {
    padding-top: 18px;
    height: 64px;
  }
</style>
