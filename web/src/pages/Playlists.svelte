<script lang="ts">
  // Every playlist, and a new one.
  import { ui } from "../state/ui.svelte";
  import { read } from "../rpc";
  import { reading } from "../state/library.svelte";
  import { newPlaylist } from "../state/menus";
  import type { Playlist } from "../state/types";
  import { W } from "../words";
  import Cards from "../ui/Cards.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import SectionTitle from "../ui/SectionTitle.svelte";

  const page = reading("playlists", () => ({ kind: "playlists" }), (asked) => read<{ playlists: Playlist[] }>(asked).then((p) => p.playlists ?? []));
  const mine = $derived((page.data ?? []).filter((p) => !p.shared));
  const shared = $derived((page.data ?? []).filter((p) => p.shared));
</script>

<Page title={W.playlists} back={!ui.wide} places sketch="Playlists" ready={!!page.data} error={page.error}>
  <!-- Offered once the list is read: a new one is for its profile. -->
  {#snippet head()}{#if page.profile !== undefined}<button class="pill small quiet" id="new-playlist" onclick={() => void newPlaylist(page.profile)}><Icon name="plus" />{W.newPlaylist}</button>{/if}{/snippet}
  {#if !page.data?.length}
    <p class="empty"><Icon name="playlist" />{W.noPlaylists}</p>
  {:else if shared.length}
    {#if mine.length}
      <SectionTitle title={W.myPlaylists} />
      <Cards playlists={mine} profile={page.profile} />
    {/if}
    <SectionTitle title={W.sharedPlaylists} />
    <Cards playlists={shared} profile={page.profile} />
  {:else}
    <Cards playlists={page.data} profile={page.profile} />
  {/if}
</Page>
