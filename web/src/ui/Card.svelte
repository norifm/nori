<script lang="ts">
  // An album's, artist's or playlist's card: its cover with the card's corners (an artist's round, its
  // name under it in the middle), its name and a quiet line under it. A right click opens its menu (with
  // Delete for a playlist the account may change, `editable`). A provider's (`remote`, not in the library
  // yet) has the cloud before its line, as Android's; one pinned to the All list (`pinned`) the pin, and its
  // menu offers Pin or Unpin there. Opened, it tells `onopen`.
  import { itemMark } from "../state/menus";
  import type { Kept, Profile, Whole } from "../state/types";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";

  let { href, kind, id, cover, title, sub = "", round = false, fallback = "music-note", editable = false, remote = false, pinned, kept, mark, onopen }: { href: string; kind: Whole; id: string; cover?: string; title: string; sub?: string; round?: boolean; fallback?: string; editable?: boolean; remote?: boolean; pinned?: boolean; kept: Kept; /** The profile it comes from, where the core marks it. */ mark?: Profile; onopen?: () => void } = $props();
  let icon = $derived(remote ? "cloud-download" : pinned ? "pin" : "");
</script>

<a class="card" class:round {href} onclick={onopen} {...itemMark(kind, id, { title, line: sub, cover }, kept, editable, pinned)}>
  <Cover src={cover} {round} radius="var(--r-card)" {fallback} {mark} />
  <span {title} class="title" class:clip={!round}>{#if icon && !sub}<Icon name={icon} inline />{/if}{title}</span>
  {#if sub}<span class="sub clip">{#if icon}<Icon name={icon} inline />{/if}{sub}</span>{/if}
</a>

<style>
  .card {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .title {
    margin-top: 8px;
    font-size: 14px;
    line-height: 19px;
    font-weight: 600;
  }
  .sub {
    min-height: 16px;
    font-size: 12.5px;
    line-height: 16px;
  }
  .round {
    text-align: center;
  }
  .card :global(.cover) {
    transition: transform var(--move-ms) var(--move-ease);
  }
  @media (hover: hover) {
    :global(html:not(.still)) .card:hover :global(.cover) {
      transform: translateY(-3px);
    }
  }
  :global(html:not(.still)) .card:active :global(.cover) {
    transform: scale(0.97);
    transition-duration: 80ms;
  }
  .card:active :global(.cover)::after {
    content: "";
    position: absolute;
    inset: 0;
    background: var(--press);
  }
  /* Two lines: names that start alike ("Aphex Twin", "Aphex Twin & …") are told apart by how they end. */
  .round .title {
    margin-top: 7px;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  /* The desktop's caption: the title 8 px under the cover, the line 18 px under it, 46 px in all. */
  @media (min-width: 720px) {
    .card {
      padding-bottom: 4px;
    }
    .title {
      line-height: 18px;
    }
    .round .title {
      margin-top: 8px;
    }
  }
</style>
