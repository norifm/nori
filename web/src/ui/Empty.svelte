<script lang="ts">
  // A page with nothing to list, as the desktop's: its glyph in a disc, what it says and a line under, in the
  // middle of the room the page leaves. `find`: what its field looks for, when nothing has it. `hero`: under a
  // page's head, which takes most of a phone's window, it follows right after, small enough to be seen there.
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  let { icon, title, line = "", find = "", hero = false }: { icon: string; title: string; line?: string; find?: string; hero?: boolean } = $props();
  const looked = $derived(find.trim());
</script>

<div class="empty note" class:hero>
  <Icon name={looked ? "search" : icon} />
  <h2>{looked ? W.nothingMatchesValues : title}</h2>
  {#if looked || line}<p>{looked ? W.nothingHas(looked) : line}</p>{/if}
</div>

<style>
  /* Under the page's title and controls, over the player: the middle of what is left. */
  .note {
    min-height: calc(100dvh - var(--top-h) - var(--bar-h) - 243px);
    justify-content: center;
    padding-block: 0;
    font-weight: 400;
  }
  .note :global(.icon) {
    width: 32px;
    height: 32px;
    padding: 20px;
    margin: 0 0 25px;
    background: color-mix(in srgb, var(--ink) 8%, var(--page));
  }
  h2 {
    margin: 0;
    font: 700 22px/30px var(--display);
    color: var(--ink);
    overflow-wrap: anywhere;
  }
  @media (max-width: 719px) {
    .hero {
      min-height: 0;
    }
    .hero :global(.icon) {
      width: 24px;
      height: 24px;
      padding: 14px;
      margin-bottom: 10px;
    }
  }
  @media (max-width: 719px) and (max-height: 640px) {
    .hero :global(.icon) {
      display: none;
    }
  }
  p {
    max-width: 60ch;
    margin: 6px 0 0;
    font-size: 14px;
    line-height: 20px;
    overflow-wrap: anywhere;
  }
</style>
