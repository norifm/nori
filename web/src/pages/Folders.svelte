<script lang="ts">
  // Music folders as a two-pane file explorer on wide windows (collapsible directory tree on the left,
  // breadcrumbs, subfolders and songs on the right), and a drill-down list on phones. Folder-level
  // playback and queue actions live in the right-click / long-press context menu.
  import { tick, untrack } from "svelte";
  import { read, readShowing } from "../rpc";
  import { found } from "../state/find.svelte";
  import { reading } from "../state/library.svelte";
  import { folderMark } from "../state/menus";
  import { itemHref, itemKey, keepPart, keptPart } from "../state/route.svelte";
  import { ui } from "../state/ui.svelte";
  import type { Directory, Folder } from "../state/types";
  import { W } from "../words";
  import Empty from "../ui/Empty.svelte";
  import Icon from "../ui/Icon.svelte";
  import { motion, still } from "../ui/motion";
  import { fade } from "svelte/transition";
  import Lines from "../ui/Lines.svelte";
  import { Near } from "../ui/near.svelte";
  import SortButton from "../ui/SortButton.svelte";
  import Page from "../ui/Page.svelte";
  import SongList from "../ui/SongList.svelte";

  const page = reading("folders", () => ({ kind: "folders" }), (asked, shown: (part: Folder[]) => void) => readShowing<{ folders: Folder[] }>(asked, (p) => shown(p.folders ?? [])).then((p) => p.folders ?? []));
  const ordered = (items: Folder[]) => reversed ? [...items].reverse() : items;
  const roots = $derived(ordered(page.data ?? []));
  let find = $state("");
  let reversed = $state(keptPart<{ reversed: boolean }>("folders")?.reversed ?? false);
  /** The tree's list, for the arrows to step through its folders. */
  let tree = $state<HTMLUListElement>();
  /** The row of the folder holding the tree's row `i`, or -1 at the top. */
  const holder = (i: number) => {
    for (let j = i - 1; j >= 0; j--) if (treeNodes[j].depth < treeNodes[i].depth) return j;
    return -1;
  };
  const kept = found(() => roots, (f) => [f.name], () => find);

  let loaded = $state<Record<string, Directory>>({});
  const left = keptPart<{ trail: Folder[]; expanded: Record<string, boolean>; reversed: boolean }>("folders");
  let expanded = $state<Record<string, boolean>>(left?.expanded ?? {});
  let loading = $state<Record<string, boolean>>({});
  /** The folder read ahead now, and those a read ahead could not read (they keep their arrow). */
  let ahead = $state<string | null>(null);
  let unreadable = $state<Record<string, boolean>>({});
  /** When the tree was last used, and a tick for the reading ahead to look again once it is left alone. */
  let used = $state(0);
  let quiet = $state(0);
  /** How long the tree is left alone before folders are read ahead: a folder opened right after another
   * is unfolded finds the server free, not reading the one before it. */
  const AHEAD_AFTER_MS = 1000;
  let trail = $state<Folder[]>(left?.trail ?? []);
  $effect(() => keepPart("folders", { trail: $state.snapshot(trail), expanded: $state.snapshot(expanded), reversed }));
  let folderError = $state<string | null>(null);

  const keyOf = (f: Folder) => itemKey(f.id, f);

  /** Reads folder `f`: one opened that is shown already, read ahead, is read again behind what it shows,
   * as it may be a day old. */
  function fetchDir(f: Folder, readingAhead = false) {
    const k = keyOf(f);
    const shown = !!loaded[k];
    if (loading[k] || (shown && readingAhead)) return;
    loading = { ...loading, [k]: true };
    if (readingAhead) ahead = k;
    // A folder read ahead is taken as kept for a day (`Client::folder_ahead`).
    void read<Directory>({ kind: readingAhead ? "folderAhead" : "folder", id: f.id, source: f.source })
      .then((d) => {
        // Nothing for a folder read ahead: it keeps its arrow, and is not read ahead again.
        if (!d && readingAhead) {
          unreadable = { ...unreadable, [k]: true };
          return;
        }
        if (d) loaded = { ...loaded, [k]: d };
        if (chosen && keyOf(chosen) === k) folderError = null;
      })
      .catch((e) => {
        if (readingAhead) unreadable = { ...unreadable, [k]: true };
        if (!shown && chosen && keyOf(chosen) === k) folderError = e instanceof Error ? e.message : String(e);
      })
      .finally(() => {
        const next = { ...loading };
        delete next[k];
        loading = next;
        if (ahead === k) ahead = null;
      });
  }

  /** Whether the tree shows folder `f` with an arrow: unless it is known to hold no folders. */
  function showsArrow(f: Folder): boolean {
    const dir = loaded[keyOf(f)];
    return dir ? dir.folders.length > 0 : (f.holdsFolders ?? true);
  }

  /** The next folder to read ahead: the chosen folder's first, whose rows on the right count what each
   * holds where their listing does not say, then the folders of open folders shown in the tree, top to
   * bottom, that only reading them would tell whether they hold folders. Not the roots: a server that
   * leaves out their counts lists artists there, which hold albums, and reading them all would ask the
   * server once per artist each visit. */
  function nextToReadAhead(): Folder | undefined {
    const unread = (k: string) => !loaded[k] && !unreadable[k] && !loading[k];
    const counted = subfolders.find((f) => f.items == null && unread(keyOf(f)));
    if (counted) return counted;
    const seen = new Set<string>();
    function walk(f: Folder, root: boolean): Folder | undefined {
      const k = keyOf(f);
      if (seen.has(k)) return undefined;
      seen.add(k);
      const dir = loaded[k];
      if (dir) {
        if (!expanded[k]) return undefined;
        for (const child of dir.folders) {
          const hit = walk(child, false);
          if (hit) return hit;
        }
        return undefined;
      }
      return !root && f.holdsFolders == null && unread(k) ? f : undefined;
    }
    for (const r of roots) {
      const hit = walk(r, true);
      if (hit) return hit;
    }
    return undefined;
  }

  // Reads ahead the shown folders whose arrows only a read tells, in the background: one at a time so a
  // long list costs the server no burst, once the tree is left alone, and none while a folder opened is
  // read, which goes first. Folding a folder drops its folders from the reading. Only on wide windows,
  // where the tree shows.
  $effect(() => {
    if (!ui.wide || ahead || Object.keys(loading).length) return;
    void quiet;
    const wait = used + AHEAD_AFTER_MS - Date.now();
    if (wait > 0) {
      const timer = setTimeout(() => quiet++, wait);
      return () => clearTimeout(timer);
    }
    const next = nextToReadAhead();
    if (next) fetchDir(next, true);
  });

  let reopened = false;

  function findPath(targetKey: string): Folder[] | null {
    const seen = new Set<string>();
    function walk(node: Folder, path: Folder[]): Folder[] | null {
      const k = keyOf(node);
      if (seen.has(k)) return null;
      seen.add(k);
      const next = [...path, node];
      if (k === targetKey) return next;
      const dir = loaded[k];
      if (dir) {
        for (const child of dir.folders) {
          const hit = walk(child, next);
          if (hit) return hit;
        }
      }
      return null;
    }
    for (const r of roots) {
      const hit = walk(r, []);
      if (hit) return hit;
    }
    return null;
  }

  function choose(f: Folder, fromParent?: Folder) {
    used = Date.now();
    const k = keyOf(f);
    const existing = trail.findIndex((c) => keyOf(c) === k);
    if (existing >= 0) {
      trail = trail.slice(0, existing + 1);
    } else if (fromParent && chosen && keyOf(chosen) === keyOf(fromParent)) {
      expanded = { ...expanded, [keyOf(fromParent)]: true };
      trail = [...trail, f];
    } else {
      trail = findPath(k) ?? [f];
    }
    folderError = null;
    fetchDir(f);
  }

  function toggle(f: Folder) {
    used = Date.now();
    const k = keyOf(f);
    const open = !expanded[k];
    expanded = { ...expanded, [k]: open };
    if (open) fetchDir(f);
  }

  function openSubfolder(f: Folder) {
    choose(f, chosen);
  }

  // Keep the first root selected on wide windows until another is picked (and reset across profile switches).
  $effect(() => {
    if (!ui.wide || page.data === undefined) return;
    if (!roots.length) {
      if (trail.length) trail = [];
      return;
    }
    const rootKey = trail[0] ? keyOf(trail[0]) : null;
    // Come back to: the folders open then, read again.
    if (!reopened && left?.trail.length && roots.some((r) => keyOf(r) === rootKey)) {
      reopened = true;
      untrack(() => {
        trail.forEach((f) => fetchDir(f));
        // The tree is read level by level: those unfolded beside the trail fold again.
        const read = new Set(trail.map(keyOf));
        expanded = Object.fromEntries(Object.entries(expanded).filter(([k]) => read.has(k)));
      });
      return;
    }
    if (!rootKey || !roots.some((r) => keyOf(r) === rootKey)) {
      loaded = {};
      expanded = {};
      loading = {};
      unreadable = {};
      trail = [roots[0]];
      folderError = null;
      fetchDir(roots[0]);
    }
  });

  const chosen = $derived(trail[trail.length - 1]);
  const chosenKey = $derived(chosen ? keyOf(chosen) : "");
  const chosenDir = $derived(chosenKey ? loaded[chosenKey] : undefined);
  const chosenLoading = $derived(chosenKey ? !!loading[chosenKey] : false);
  const subfolders = $derived(ordered(chosenDir?.folders ?? []));
  const songs = $derived(chosenDir?.songs ?? []);
  const seconds = $derived(songs.reduce((sum, s) => sum + (s.duration || 0), 0));
  const caption = $derived(chosenDir ? W.folderCaption(subfolders.length, songs.length, seconds) : "");

  type TreeNode = { key: string; folder: Folder; name: string; depth: number; expanded: boolean; hasChildren: boolean; selected: boolean };

  const treeNodes = $derived.by(() => {
    const q = find.trim().toLowerCase();
    const out: TreeNode[] = [];
    const seen = new Set<string>();
    function collect(f: Folder, depth: number, target: TreeNode[]): boolean {
      const k = keyOf(f);
      if (seen.has(k)) return false;
      seen.add(k);
      const name = W.folderTitle(f.name);
      const dir = loaded[k];
      const hasChildren = showsArrow(f);
      const isExpanded = !!expanded[k];
      const selected = k === chosenKey;
      if (!q) {
        target.push({ key: k, folder: f, name, depth, expanded: isExpanded, hasChildren, selected });
        if (isExpanded && dir) {
          for (const child of ordered(dir.folders)) collect(child, depth + 1, target);
        }
        return true;
      }
      const selfHit = name.toLowerCase().includes(q);
      const childRows: TreeNode[] = [];
      let childHit = false;
      if (dir) {
        for (const child of ordered(dir.folders)) {
          if (collect(child, depth + 1, childRows)) childHit = true;
        }
      }
      if (!selfHit && !childHit) return false;
      target.push({ key: k, folder: f, name, depth, expanded: isExpanded || childHit, hasChildren, selected });
      target.push(...childRows);
      return true;
    }
    for (const r of roots) collect(r, 0, out);
    return out;
  });

  /** The folder whose row has the focus, or is about to: a folder read in above moves the row down the tree,
   * which must not lose it. */
  let focusedKey = $state<string | null>(null);
  const focusedAt = $derived(focusedKey === null ? -1 : treeNodes.findIndex((n) => n.key === focusedKey));
  const chosenAt = $derived(treeNodes.findIndex((n) => n.selected));
  /** The rows drawn of a long tree: those near sight, the chosen one, where the keys return to, and the focused
   * one with the rows beside it. */
  const near = new Near(() => treeNodes.length, "li[data-piece]", () => [chosenAt, ...(focusedAt < 0 ? [] : [focusedAt - 1, focusedAt, focusedAt + 1])], () => treeNodes.map((n) => n.key));
  const nearSub = new Near(() => subfolders.length, "li[data-piece]", () => [], () => subfolders.map(keyOf));
  /** Each row's place among the folders beside it in the one that holds them, and how many those are, for a
   * screen reader where not all of the tree is drawn. */
  const places = $derived.by(() => {
    /** The levels open at a row, each counting its folders. */
    const open: { of: number }[] = [];
    return treeNodes.map((n) => {
      open.length = Math.min(open.length, n.depth + 1);
      const level = (open[n.depth] ??= { of: 0 });
      return { level, at: ++level.of };
    });
  });
  /** Gives the tree's row `at` the focus, drawn first where it is far from sight. */
  async function focusRow(at: number) {
    focusedKey = treeNodes[at].key;
    await tick();
    tree?.querySelector<HTMLElement>(`[data-piece="${at}"] .node`)?.focus();
  }
</script>

<Page bind:find section="Folders" sketch="Genres" ready={!!page.data} error={page.error} again={page.again}>
  {#if !ui.wide || !roots.length || !treeNodes.length}{@render bar()}{/if}
  {#if page.data && !roots.length}
    <Empty icon="folder" title={W.none.Folders} line={W.noneYet} />
  {:else if ui.wide}
    {#if find.trim() && !treeNodes.length}
      <Empty icon="folder" title={W.none.Folders} {find} />
    {:else if roots.length}
      <div class="panes">
        <!-- The keys (shortcuts.svelte.ts): Enter shows a folder beside and leads them to what it holds. -->
        <div class="side">
        {@render bar()}
        <ul class="tree" role="tree" aria-label={W.librarySections.Folders} data-key-pane="side" bind:this={tree} use:near.watch>
          {#each near.pieces as p (p.gap ? `gap:${p.nth}` : treeNodes[p.at].key)}
            {#if p.gap}<li class="gap" aria-hidden="true" style:height={near.tall(p)}></li>{:else}
            {@const i = p.at}
            {@const n = treeNodes[i]}
            <li role="treeitem" aria-selected={n.selected} aria-expanded={n.hasChildren ? n.expanded : undefined} data-piece={i} aria-level={near.long ? n.depth + 1 : undefined} aria-setsize={near.long ? places[i].level.of : undefined} aria-posinset={near.long ? places[i].at : undefined}>
              <div
                class="node"
                class:chosen={n.selected}
                style:--depth={Math.min(n.depth, 6)}
                role="button"
                tabindex="0"
                {...folderMark(n.folder.id, n.name, n.folder)}
                onfocusin={() => (focusedKey = n.key)}
                onfocusout={() => focusedKey === n.key && (focusedKey = null)}
                onclick={() => choose(n.folder)}
                ondblclick={() => {
                  choose(n.folder);
                  if (n.hasChildren && !n.expanded) toggle(n.folder);
                }}
                onkeydown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.preventDefault();
                    choose(n.folder);
                  } else if (e.key === "ArrowRight" && n.hasChildren && !n.expanded) {
                    e.preventDefault();
                    toggle(n.folder);
                  } else if (e.key === "ArrowLeft" && n.hasChildren && n.expanded) {
                    e.preventDefault();
                    toggle(n.folder);
                  } else if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
                    // Into the open folder, or out to the one holding it, as file managers' trees; nothing to
                    // open is no seek.
                    e.preventDefault();
                    const to = e.key === "ArrowRight" ? (n.expanded && treeNodes[i + 1]?.depth > n.depth ? i + 1 : -1) : holder(i);
                    if (to >= 0) void focusRow(to);
                  }
                }}
              >
                <span class="fold-slot">
                  {#if n.hasChildren}
                    <button
                      type="button"
                      class="fold"
                      aria-label={n.name}
                      onclick={(e) => {
                        e.stopPropagation();
                        toggle(n.folder);
                      }}
                    >
                      <Icon name={n.expanded ? "nav-arrow-down" : "nav-arrow-right"} />
                    </button>
                  {/if}
                </span>
                <span class="folder-icon" class:lit={n.selected}><Icon name="folder" /></span>
                <span class="clip node-name">{n.name}</span>
              </div>
            </li>
            {/if}
          {/each}
        </ul>
        </div>
        <section class="chosen-pane" data-key-pane="beside">
          {#if chosen}
            <nav class="crumbs" aria-label={W.librarySections.Folders}>
              {#each trail as c, i (keyOf(c))}
                {#if i > 0}<span class="sep"><Icon name="nav-arrow-right" /></span>{/if}
                {#if i + 1 < trail.length}
                  <button type="button" class="crumb" {...folderMark(c.id, W.folderTitle(c.name), c)} onclick={() => choose(c)}>{W.folderTitle(c.name)}</button>
                {:else}
                  <span class="crumb-now clip" {...folderMark(c.id, W.folderTitle(c.name), c)}>{W.folderTitle(c.name)}</span>
                {/if}
              {/each}
            </nav>
            <div class="caption">{caption}</div>
            {#if folderError}
              <p class="empty">{folderError}</p>
            {:else if chosenDir}
              {#if subfolders.length}
                <ul class="subfolders" use:nearSub.watch>
                  {#each nearSub.pieces as p (p.gap ? `gap:${p.nth}` : keyOf(subfolders[p.at]))}
                    {#if p.gap}<li class="gap" aria-hidden="true" style:height={nearSub.tall(p)}></li>{:else}
                    {@const f = subfolders[p.at]}
                    <li data-piece={p.at} aria-setsize={nearSub.long ? subfolders.length : undefined} aria-posinset={nearSub.long ? p.at + 1 : undefined}>
                      <button type="button" class="sub-row" {...folderMark(f.id, W.folderTitle(f.name), f)} onclick={() => openSubfolder(f)}>
                        <span class="sub-icon"><Icon name="folder" /></span>
                        <span class="clip sub-name">{W.folderTitle(f.name)}</span>
                        <!-- How many items it holds, as read or listed; nothing until known. -->
                        {#if (loaded[keyOf(f)]?.items ?? f.items) != null}<span class="sub-count" in:fade={{ duration: still() ? 0 : motion.fadeMs }}>{loaded[keyOf(f)]?.items ?? f.items}</span>{/if}
                        <span class="sub-arrow"><Icon name="nav-arrow-right" /></span>
                      </button>
                    </li>
                    {/if}
                  {/each}
                </ul>
              {/if}
              {#if songs.length}
                <div class:after-folders={subfolders.length > 0}>
                  <SongList {songs} kind="Folder" id={chosen.id} />
                </div>
              {:else if !subfolders.length && !chosenLoading}
                <Empty icon="folder" title={W.empty} />
              {/if}
            {/if}
          {/if}
        </section>
      </div>
    {/if}
  {:else}
    {#if find.trim() && !kept.rows.length}
      <Empty icon="folder" title={W.none.Folders} {find} />
    {/if}
    <Lines lines={kept.rows.map((f) => ({ key: itemKey(f.id, f), href: itemHref("folder", f.id, f), name: W.folderTitle(f.name), icon: "folder" }))} />
  {/if}
</Page>

{#snippet bar()}
  <div class="bar list-bar">
    <SortButton name="name" way={reversed ? "down" : "up"} orders={["name"]} labels={W.artistSorts} choose={() => reversed = !reversed} />
  </div>
{/snippet}

<style>
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .empty {
    display: flex;
    align-items: center;
    gap: 8px;
    color: var(--ink2);
  }
  /* Matches Desktop's two-pane geometry: collapsible directory tree on the left, contents on the right. */
  .panes {
    position: sticky;
    top: var(--top-h);
    height: calc(100dvh - var(--top-h));
    margin: 0 calc(-1 * var(--gutter)) calc(-1 * (var(--bar-h) + var(--gap-section)));
    display: grid;
    grid-template-columns: calc(var(--gutter) - 12px + clamp(208px, (100cqw - 2 * var(--gutter)) * 0.35, 300px)) minmax(0, 1fr);
  }
  .side {
    display: flex;
    flex-direction: column;
    min-height: 0;
    border-right: 1px solid var(--hair);
  }
  .side .list-bar {
    flex: none;
    margin: 0 12px 10px var(--gutter);
  }
  .tree,
  .chosen-pane {
    overflow-y: auto;
    padding-bottom: calc(var(--bar-h) + 12px);
  }
  .tree {
    padding: 0 12px calc(var(--bar-h) + 12px) calc(var(--gutter) - 12px);
  }
  .node {
    display: flex;
    align-items: center;
    gap: 4px;
    width: 100%;
    height: 36px;
    padding: 0 10px 0 calc(6px + var(--depth, 0) * 16px);
    border-radius: 8px;
    font-size: 13px;
    text-align: left;
    cursor: pointer;
    box-sizing: border-box;
    user-select: none;
  }
  .node:hover {
    background: var(--hover);
  }
  .node:active {
    background: var(--press);
  }
  .node.chosen {
    background: var(--surface);
    box-shadow: inset 0 0 0 var(--hairline) var(--hair);
    font-weight: 600;
  }
  .fold-slot {
    width: 22px;
    height: 26px;
    flex: none;
    display: grid;
    place-items: center;
  }
  .fold {
    width: 22px;
    height: 26px;
    border-radius: 6px;
    display: grid;
    place-items: center;
    color: var(--ink2);
  }
  .fold:hover {
    background: var(--hover);
    color: var(--ink);
  }
  .fold :global(.icon) {
    width: 13px;
    height: 13px;
  }
  .folder-icon {
    display: grid;
    place-items: center;
    color: var(--ink2);
    flex: none;
    margin-inline-end: 2px;
  }
  .folder-icon.lit {
    color: var(--ink);
  }
  .folder-icon :global(.icon) {
    width: 15px;
    height: 15px;
  }
  .node-name {
    flex: 1;
    min-width: 0;
  }
  .chosen-pane {
    padding: 0 var(--gutter) calc(var(--bar-h) + 12px) 30px;
    min-width: 0;
  }
  .crumbs {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px;
    min-height: 30px;
  }
  .sep {
    display: grid;
    place-items: center;
    color: var(--ink2);
    flex: none;
  }
  .sep :global(.icon) {
    width: 13px;
    height: 13px;
  }
  .crumb {
    padding: 2px 5px;
    border-radius: 6px;
    font-size: 14px;
    font-weight: 500;
    color: var(--ink2);
    max-width: 220px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .crumb:hover {
    background: var(--hover);
    color: var(--ink);
  }
  .crumb-now {
    font-size: 22px;
    line-height: 30px;
    font-weight: 700;
    letter-spacing: -0.3px;
    color: var(--ink);
    min-width: 0;
  }
  .caption {
    margin: 4px 0 10px;
    padding-bottom: 10px;
    border-bottom: 1px solid var(--line);
    font-size: 12px;
    font-weight: 600;
    color: var(--ink2);
    min-height: 15px;
  }
  .subfolders {
    margin: 0 -8px;
  }
  .sub-row {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    height: 40px;
    padding: 0 8px;
    border-radius: 8px;
    font-size: 14px;
    text-align: left;
  }
  .sub-row:hover {
    background: var(--hover);
  }
  .sub-row:active {
    background: var(--press);
  }
  .sub-icon,
  .sub-count {
    flex: none;
    color: var(--ink2);
    font-size: 13px;
    font-variant-numeric: tabular-nums;
  }
  .sub-arrow {
    display: grid;
    place-items: center;
    color: var(--ink2);
    flex: none;
  }
  .sub-icon :global(.icon) {
    width: 16px;
    height: 16px;
  }
  .sub-arrow :global(.icon) {
    width: 15px;
    height: 15px;
  }
  .sub-name {
    flex: 1;
    min-width: 0;
  }
  .after-folders {
    margin-top: 12px;
  }
</style>
