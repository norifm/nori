<script lang="ts">
  // Top-level music folders, each opening its directory listing (`Read::FolderIndex`).
  import { read } from "../rpc";
  import { found } from "../state/find.svelte";
  import { reading } from "../state/library.svelte";
  import { itemHref, itemKey } from "../state/route.svelte";
  import type { Folder } from "../state/types";
  import { W } from "../words";
  import FindField from "../ui/FindField.svelte";
  import Icon from "../ui/Icon.svelte";
  import Lines from "../ui/Lines.svelte";
  import Page from "../ui/Page.svelte";

  const page = reading("folders", () => ({ kind: "folders" }), (asked) => read<{ folders: Folder[] }>(asked).then((p) => p.folders ?? []));
  let find = $state("");
  const kept = found(() => page.data ?? [], (f) => [f.name], () => find);
</script>

<Page section="Folders" sketch="Genres" ready={!!page.data} error={page.error}>
  {#snippet head()}<FindField bind:value={find} label={W.find} />{/snippet}
  {#if find.trim() && !kept.rows.length}
    <p class="empty"><Icon name="search" />{W.nothingMatches(find.trim())}</p>
  {:else if page.data && !page.data.length}
    <p class="empty"><Icon name="folder" />{W.noFolders}</p>
  {/if}
  <Lines lines={kept.rows.map((f) => ({ key: itemKey(f.id, f), href: itemHref("folder", f.id, f), name: W.folderTitle(f.name), icon: "folder" }))} />
</Page>
