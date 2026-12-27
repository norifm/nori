<script lang="ts">
  // The artist's releases by kind, followed by provider songs and similar artists. The header opens
  // with what the card knew while the artist and biography load independently.
  import { slide } from "svelte/transition";
  import { ask, readShowing } from "../rpc";
  import { hostConfig } from "../state/hostConfig.svelte";
  import { known } from "../state/known";
  import { reading, sealed } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { itemKey } from "../state/route.svelte";
  import type { Album, Artist, Song } from "../state/types";
  import { W } from "../words";
  import { motion, still } from "../ui/motion";
  import { itemMark } from "../state/menus";
  import Hero from "../ui/Hero.svelte";
  import Cards from "../ui/Cards.svelte";
  import Page from "../ui/Page.svelte";
  import Reads from "../ui/Reads.svelte";
  import PageTools from "../ui/PageTools.svelte";
  import Seal from "../ui/Seal.svelte";
  import SongList from "../ui/SongList.svelte";

  let { id, source }: { id: string; source?: string } = $props();
  type Group = { kind: string; albums: number[] };
  /** The core's `ArtistAbout`. */
  type About = { biography: string | null; lastFm: string | null; musicbrainz: string | null; similar: Artist[] };
  /** The artist the page is of, told from another source's of the same id. */
  const artistKey = $derived(itemKey(id, { source }));
  /** The about part read last, by the artist it is of. */
  let aboutRead = $state.raw<About & { of: string }>();
  type ArtistRead = { artist: Artist; picture?: string; albums: Album[]; songs: Song[]; few: number; groups: Group[]; releaseSongs: number | null; filling: boolean };
  type Shown = ArtistRead & { tools: string[] };
  const page = reading(
    "artist",
    () => ({ id, source }),
    async (asked, shown: (part: Shown) => void): Promise<Shown> => {
      const tools = async (d: ArtistRead) => ({ ...d, tools: JSON.parse(await ask<string>("page_actions", "Artist", d.songs.length, asked.id)) as string[] });
      // With the page: a provider answers both from one read of the artist. A page without it is still the page.
      const of = itemKey(asked.id, asked);
      const about = (a: About) => of === artistKey && (aboutRead = { ...a, of });
      void readShowing<About>({ kind: "artistAbout", ...asked }, about).then(about, () => {});
      let whole = false;
      const d = await tools(await readShowing<ArtistRead>({ kind: "artist", ...asked }, (part) => void tools(part).then((t) => !whole && shown(t))));
      whole = true;
      return d;
    },
  );
  const data = $derived(page.data);
  // Until the artist is read, what the card that opened the page knew.
  const a = $derived(data?.artist ?? known("artist", id, { source }));
  $effect(() => {
    if (a) hostConfig.shown = { id: a.id, own: !a.remote };
  });
  // Its seal, asked again once the marks move, also before the artist is read.
  const artistSeal = sealed("artist", () => (a ? [a] : []));
  const albums = $derived(data?.albums ?? []);
  const songs = $derived(data?.songs ?? []);
  const shelves = $derived((data?.groups ?? []).map((g) => ({ name: W.shelf(g.kind), albums: g.albums.map((i) => albums[i]) })));
  const about = $derived(aboutRead?.of === artistKey ? aboutRead : undefined);
  const links = $derived([about?.lastFm && { name: W.lastFm, url: about.lastFm }, about?.musicbrainz && { name: W.musicBrainz, url: about.musicbrainz }].filter((l) => !!l));
  // The biography four lines long until More, which shows only when there is more.
  let bio = $state<HTMLElement>();
  let open = $state(false);
  let longer = $state(false);
  $effect(() => {
    void about?.biography;
    open = false;
    longer = !!bio && bio.scrollHeight > bio.clientHeight + 1;
  });
  const label = $derived.by(() => {
    if (!data) return a?.albumCount ? W.releases(a.albumCount) : "";
    if (data.filling) return "";
    if (!albums.length) return songs.length ? W.songCount(songs.length) : "";
    const n = page.data?.releaseSongs ?? 0;
    return [W.releases(albums.length), n ? W.songCount(n) : ""].filter(Boolean).join(" · ");
  });
</script>

<Page libraryPage back narrow sketch="Artist" ready={!!a} error={page.error} again={page.again}>
  {#if a}
    <Hero
      cover={data?.picture ?? a.cover ?? albums[0]?.cover}
      record={a.id}
      title={a.name}
      fallback="user"
      {label}
      item={itemMark("artist", a.id, { title: a.name, cover: a.cover }, a)}
      page={{ kind: "Artist", id: a.id, source: a.source }}
      onplay={(s) => void player.playWhole("artist", id, s, a)}
    >
      {#snippet seal()}
        {#if !remote.jam?.guest}<Seal what="artist" id={a.id} source={a.source} on={artistSeal(a)} />{/if}
      {/snippet}
      {#snippet actions()}
        {#if data}<PageTools tools={data.tools} artist={a} />{/if}
      {/snippet}
    </Hero>
    <Reads ready={!!data || !!page.error} reading="Artist" known />
    {#if about?.biography || links.length}
      <div class="about" in:slide={{ duration: still() ? 0 : motion.moveMs }}>
        {#if about?.biography}<p class="bio" class:open bind:this={bio}>{about.biography}</p>{/if}
        <div class="links">
          {#if longer || open}<button class="text-action" onclick={() => (open = !open)}>{open ? W.less : W.more}</button>{/if}
          {#each links as l (l.url)}<a class="text-action" href={l.url} target="_blank" rel="noopener">{l.name}</a>{/each}
        </div>
      </div>
    {/if}
    {#each shelves as s, n (n)}
      <h2 class="section">{s.name}</h2>
      <Cards albums={s.albums} row />
    {/each}
    {#if songs.length}<h2 class="section">{W.songs}</h2><SongList {songs} kind="Artist" id={a.id} source={a.source} shown={data?.few} />{/if}
    {#if about?.similar.length}<h2 class="section">{W.similarArtists}</h2><Cards artists={about.similar} row />{/if}
  {/if}
</Page>

<style>
  /* The biography at a reading width, four lines until More; then where to read on. */
  .about {
    max-width: 760px;
  }
  .bio {
    font-size: 14px;
    line-height: 20px;
    white-space: pre-line;
    display: -webkit-box;
    -webkit-line-clamp: 4;
    line-clamp: 4;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .bio.open {
    display: block;
  }
  .links {
    display: flex;
    flex-wrap: wrap;
    margin: 4px 0 0 -12px;
  }
  .links a {
    display: inline-flex;
    align-items: center;
  }
</style>
