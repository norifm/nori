<script lang="ts">
  // One level of the folder tree (`Read::FolderById`): used on narrow windows and direct `#/folder/...` links.
  // Playback and queue actions live on the folder's long-press / right-click menu; tapping a song plays from it.
  import { readShowing } from "../rpc";
  import { reading } from "../state/library.svelte";
  import { folderMark } from "../state/menus";
  import { itemHref, itemKey } from "../state/route.svelte";
  import type { Directory } from "../state/types";
  import { W } from "../words";
  import Empty from "../ui/Empty.svelte";
  import Lines from "../ui/Lines.svelte";
  import Page from "../ui/Page.svelte";
  import SongList from "../ui/SongList.svelte";

  let { id, source }: { id: string; source?: string } = $props();
  const page = reading("folder", () => ({ kind: "folder", id, source }), (asked, shown: (part: Directory) => void) => readShowing<Directory>(asked, shown));
  const dir = $derived(page.data);
  const folders = $derived(dir?.folders ?? []);
  const songs = $derived(dir?.songs ?? []);
  const seconds = $derived(songs.reduce((sum, s) => sum + (s.duration || 0), 0));
  const caption = $derived(dir ? W.folderCaption(folders.length, songs.length, seconds) : "");
</script>

<Page libraryPage title={dir ? W.folderTitle(dir.name) : ""} back sketch="Songs" ready={!!dir} error={page.error} again={page.again}>
  {#if caption}
    <div class="caption" {...folderMark(id, dir ? W.folderTitle(dir.name) : "", { source })}>{caption}</div>
  {/if}
  {#if folders.length}
    <Lines lines={folders.map((f) => ({ key: itemKey(f.id, f), href: itemHref("folder", f.id, f), name: W.folderTitle(f.name), icon: "folder" }))} />
  {/if}
  {#if songs.length}
    <div class:after-folders={folders.length > 0}>
      <SongList {songs} kind="Folder" {id} />
    </div>
  {:else if dir && !folders.length}
    <Empty icon="folder" title={W.empty} />
  {/if}
</Page>

<style>
  .caption {
    margin: -12px 0 10px;
    padding-bottom: 12px;
    border-bottom: 1px solid var(--line);
    color: var(--ink2);
    font-size: 13px;
    font-weight: 600;
  }
  .after-folders {
    margin-top: 12px;
  }
</style>
