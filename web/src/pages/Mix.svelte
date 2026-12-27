<script lang="ts">
  // A mix from "For you": its songs as they play (the core's `mix_page`, drawn for this day or week if it
  // was not yet), under its name and what it is made from, with Play and Shuffle.
  import { ask, askShowing, unlessElsewhere } from "../rpc";
  import { addToPlaylist, itemMark } from "../state/menus";
  import { reading } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import type { MixPage } from "../state/types";
  import { W } from "../words";
  import Empty from "../ui/Empty.svelte";
  import Hero from "../ui/Hero.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import SongList from "../ui/SongList.svelte";

  let { id }: { id: string } = $props();
  const page = reading("mix", () => id, (mix, shown: (page: MixPage | null) => void) => askShowing<MixPage | null>("mix_page_showing", [mix], shown));
  const mix = $derived(page.data);
  const songs = $derived(mix?.songs ?? []);
  let drawing = $state(false);
  async function redraw() {
    drawing = true;
    try {
      await ask("mix_redraw", id);
      page.again();
    } catch (e) {
      unlessElsewhere(e);
    } finally {
      drawing = false;
    }
  }
</script>

<Page back narrow sketch="Mix" ready={page.data !== undefined} error={page.error} again={page.again}>
  {#if mix}
    <Hero cover={mix.covers[0]} mosaic={mix.covers.length >= 4 ? mix.covers : undefined} title={W.mixNames[mix.name] ?? mix.name} fallback="sparks" item={itemMark("mix", id, { title: W.mixNames[mix.name] ?? mix.name, cover: mix.covers[0] }, { source: null })} label={songs.length ? W.listCaption(songs.length, mix.seconds) : ""} playable={songs.length > 0} page={{ kind: "Mix", id }} onplay={(s) => void player.play(songs, 0, s, "Mix", id)}>
      {#snippet actions()}
        {#if mix.refreshable}<button class="glyph" aria-label={W.newMix} title={W.newMix} disabled={drawing} onclick={() => void redraw()}><Icon name="refresh-double" /></button>{/if}
        {#if songs.length}<button class="glyph" aria-label={W.more} title={W.more} onclick={() => void addToPlaylist(songs)}><Icon name="more-horiz" /></button>{/if}
      {/snippet}
    </Hero>
    {#if songs.length}<SongList {songs} kind="Mix" {id} />{:else}<Empty icon="music-note" title={W.noSongs} />{/if}
  {:else}<Empty icon="music-note" title={W.empty} />{/if}
</Page>
