<script lang="ts">
  // A favorite on a song, album or artist, or a playlist pinned here (`what`), drawn as `on`: the seal 好. Not a favorite it is its
  // outline in the quiet ink; a favorite it is the stamped seal in the accent, stamped down when the
  // click made it one. A seal that changes by itself (another song) is drawn, not stamped. Its glyph is the
  // size of the glyphs beside it (its row sets them), so its line is theirs; its target is 48 px.
  import { library } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  // `played`: the player's song, of the profile what plays was read of; else an item of the pages'.
  let { what, id, source, mixed = false, on, played = false }: { what: "song" | "album" | "artist" | "playlist"; id: string; source: string | null | undefined; mixed?: boolean; on: boolean; played?: boolean } = $props();
  const of = $derived(played ? player.nowProfile : library.shown);
  let stamp = $state(false);

  // A favorite taken off ends the stamp.
  $effect(() => {
    if (!on) stamp = false;
  });
</script>

<!-- For the profile its item was read of; none while that is not known. -->
<button
  class="glyph seal"
  class:on
  class:stamp
  title={on ? W.removeFromFavorites : W.addToFavorites}
  aria-label={on ? W.removeFromFavorites : W.addToFavorites}
  aria-pressed={on}
  disabled={of === undefined}
  onclick={(e) => {
    e.stopPropagation();
    const profile = of;
    if (profile === undefined) return;
    stamp = !on;
    void (what === "playlist" ? library.pin(id, { source, mixed }, !on, profile) : library.change({ kind: "star", what, id, source: source ?? undefined, on: !on }, profile).then(() => player.refresh()));
  }}><Icon name={on ? "sealed" : "seal"} /></button
>

<style>
  .seal {
    color: var(--ink2);
  }
  .seal.on {
    color: var(--accent);
  }
</style>
