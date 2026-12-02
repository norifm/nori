<script lang="ts">
  // A mix from "For you": its songs as they play (the core's `mix_page`, drawn for this day or week if it
  // was not yet), under its name and what it is made from, with Play and Shuffle.
  import { ask } from "../rpc";
  import { addToPlaylist, itemMark } from "../state/menus";
  import { reading } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import type { MixPage } from "../state/types";
  import { W } from "../words";
  import Hero from "../ui/Hero.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import SongList from "../ui/SongList.svelte";

  let { id }: { id: string } = $props();
  const page = reading("mix", () => id, async (mix) => JSON.parse(await ask<string>("mix_page", mix)) as MixPage | null);
  const mix = $derived(page.data);
  const songs = $derived(mix?.songs ?? []);
</script>

<Page back sketch="Mix" ready={page.data !== undefined} error={page.error}>
  {#if mix}
    <Hero cover={mix.covers[0]} title={W.mixNames[mix.name] ?? mix.name} fallback="sparks" item={itemMark("mix", id, { title: W.mixNames[mix.name] ?? mix.name, cover: mix.covers[0] }, { source: null })} label={songs.length ? W.listCaption(songs.length, mix.seconds) : ""} playable={songs.length > 0} onplay={(s) => void player.play(songs, 0, s, "Mix", id)}>
      {#snippet actions()}
        {#if songs.length}<button class="glyph" aria-label={W.more} title={W.more} onclick={() => void addToPlaylist(songs)}><Icon name="more-horiz" /></button>{/if}
      {/snippet}
    </Hero>
    {#if songs.length}<SongList {songs} kind="Mix" {id} />{:else}<p class="empty"><Icon name="music-note" />{W.noSongs}</p>{/if}
  {:else}<p class="empty">{W.empty}</p>{/if}
</Page>
