<script lang="ts">
  // One level of the folder tree (`Read::FolderById`): subfolders first, then its songs.
  import { read } from "../rpc";
  import { addToPlaylist } from "../state/menus";
  import { reading } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import { itemHref, itemKey } from "../state/route.svelte";
  import type { Directory } from "../state/types";
  import { W } from "../words";
  import Icon from "../ui/Icon.svelte";
  import Lines from "../ui/Lines.svelte";
  import Page from "../ui/Page.svelte";
  import SongList from "../ui/SongList.svelte";

  let { id, source }: { id: string; source?: string } = $props();
  const page = reading("folder", () => ({ kind: "folder", id, source }), (asked) => read<Directory>(asked));
  const dir = $derived(page.data);
  const folders = $derived(dir?.folders ?? []);
  const songs = $derived(dir?.songs ?? []);
  const seconds = $derived(songs.reduce((sum, s) => sum + (s.duration || 0), 0));
  const caption = $derived(dir ? W.folderCaption(folders.length, songs.length, seconds) : "");
</script>

<Page title={dir ? W.folderTitle(dir.name) : ""} back sketch="Songs" ready={!!dir} error={page.error}>
  {#snippet head()}
    {#if caption || songs.length}
      <div class="actions">
        {#if caption}<span class="caption">{caption}</span>{/if}
        {#if songs.length}
          <button class="pill small" onclick={() => void player.play(songs, 0, false, "Folder", id)}><Icon name="play-solid" />{W.play}</button>
          <button class="pill small quiet" onclick={() => void player.play(songs, 0, true, "Folder", id)}><Icon name="shuffle" />{W.shuffle}</button>
          <span class="grow"></span>
          <button class="glyph" aria-label={W.more} title={W.more} onclick={() => void addToPlaylist(songs)}><Icon name="more-horiz" /></button>
        {/if}
      </div>
    {/if}
  {/snippet}
  {#if folders.length}
    <Lines lines={folders.map((f) => ({ key: itemKey(f.id, f), href: itemHref("folder", f.id, f), name: W.folderTitle(f.name), icon: "folder" }))} />
  {/if}
  {#if songs.length}
    <div class:after-folders={folders.length > 0}>
      <SongList {songs} kind="Folder" {id} />
    </div>
  {:else if dir && !folders.length}
    <p class="empty"><Icon name="folder" />{W.empty}</p>
  {/if}
</Page>

<style>
  .caption {
    color: var(--ink2);
    font-size: 13px;
    margin-inline-end: 6px;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .grow {
    flex: 1;
  }
  .after-folders {
    margin-top: 16px;
  }
</style>
