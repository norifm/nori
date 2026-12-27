<script lang="ts">
  // An album: its head (what the list holds and what the core offers for its songs, `page_actions`), and its
  // songs by number, a disc at a time as the core laid them out. Its head shows at once from what the card that
  // opened it knew (`known`).
  import { ask, readShowing } from "../rpc";
  import { hostConfig } from "../state/hostConfig.svelte";
  import { known } from "../state/known";
  import { reading, sealed } from "../state/library.svelte";
  import { addToPlaylist, itemMark } from "../state/menus";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { itemHref } from "../state/route.svelte";
  import type { Album, Song } from "../state/types";
  import { W } from "../words";
  import Hero from "../ui/Hero.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import Reads from "../ui/Reads.svelte";
  import PageTools from "../ui/PageTools.svelte";
  import Seal from "../ui/Seal.svelte";
  import SongList from "../ui/SongList.svelte";

  let { id, source }: { id: string; source?: string } = $props();
  type Disc = { disc: number; headed: boolean; title: string; songs: number[]; lines: string[] };
  type AlbumRead = { album: Album; songs: Song[]; seconds: number; discs: Disc[]; quality: string | null };
  type Shown = AlbumRead & { tools: string[] };
  const page = reading(
    "album",
    () => ({ kind: "album", id, source }),
    async (asked, shown: (part: Shown) => void): Promise<Shown> => {
      const tools = async (d: AlbumRead) => ({ ...d, tools: JSON.parse(await ask<string>("page_actions", "Album", d.songs.length, null, null, !d.album.remote)) as string[] });
      let whole = false;
      const d = await tools(await readShowing<AlbumRead>(asked, (part) => void tools(part).then((t) => !whole && shown(t))));
      whole = true;
      return d;
    },
  );
  const data = $derived(page.data);
  // Until the album is read, what the card that opened it knew.
  const a = $derived(data?.album ?? known("album", id, { source }));
  $effect(() => {
    if (a) hostConfig.shown = { id: a.id, own: !a.remote };
  });
  // Its seal, asked again once the marks move elsewhere.
  const albumSeal = sealed("album", () => (data ? [data.album] : []));
  const songs = $derived(data?.songs ?? []);
  const label = $derived(
    data
      ? [data.album.year || "", W.songCount(songs.length), W.time(data.seconds * 1000), data.quality ?? ""].filter(Boolean).join(" · ")
      : a
        ? [a.year || "", a.songCount ? W.songCount(a.songCount) : "", a.duration ? W.time(a.duration * 1000) : ""].filter(Boolean).join(" · ")
        : "",
  );
</script>

<Page libraryPage back narrow sketch="Album" ready={!!a} error={page.error} again={page.again}>
  {#if a}
    <Hero cover={a.cover} record={a.id} title={a.name} {label} item={itemMark("album", a.id, { title: a.name, line: a.artist, cover: a.cover }, a)} playable={!!data} page={{ kind: "Album", id: a.id, source: a.source }} onplay={(shuffle) => void player.play(songs, 0, shuffle, "Album", a.id, a.source)}>
      {#snippet by()}{#if a.artistId}<a href={itemHref("artist", a.artistId, a)}>{a.artist}</a>{:else}{a.artist}{/if}{/snippet}
      {#snippet seal()}
        {#if !remote.jam?.guest}<Seal what="album" id={a.id} source={a.source} on={albumSeal(a)} />{/if}
      {/snippet}
      {#snippet actions()}
        {#if data}
          <PageTools tools={data.tools} {songs} share={{ kind: "Album", id: data.album.id, source: data.album.source ?? undefined, title: data.album.name, line: data.album.artist, cover: data.album.cover ?? "" }} />
          <button class="glyph" aria-label={W.more} title={W.more} onclick={() => void addToPlaylist(songs)}><Icon name="more-horiz" /></button>
        {/if}
      {/snippet}
    </Hero>
    <Reads ready={!!data || !!page.error} reading="Album" known />
    {#each data?.discs ?? [] as disc (disc.disc)}
      {#if disc.headed}<h2 class="section">{disc.title ? W.discTitled(disc.disc, disc.title) : W.disc(disc.disc)}</h2>{/if}
      <SongList {songs} kind="Album" id={a.id} source={a.source} numbered rows={disc.songs} lines={disc.lines} />
    {/each}
  {/if}
</Page>
