<script lang="ts">
  import { ask, Elsewhere } from "../rpc";
  import { library } from "../state/library.svelte";
  import { refreshPlaylistSearch } from "../state/search.svelte";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Cover from "./Cover.svelte";

  let { edit }: { edit: NonNullable<typeof ui.editingPlaylist> } = $props();
  const original = $derived(JSON.stringify({ ...edit.playlist, name: edit.head.title }));
  let name = $state(ui.editingPlaylist?.head.title ?? "");
  let allowed = $state(false);
  let busy = $state(false);
  let error = $state("");
  let png = $state.raw<Uint8Array<ArrayBuffer>>();
  let preview = $state<string>();
  let dialog: HTMLDialogElement;
  let field: HTMLInputElement;
  let picker: HTMLInputElement;
  const ready = $derived(!busy && !!name.trim() && (name.trim() !== edit.head.title || !!png));

  $effect(() => {
    dialog.showModal();
    field.select();
    void ask<boolean>("playlist_cover_allowed", original).then((ok) => (allowed = ok), () => {});
  });
  $effect(() => {
    if (!png) return;
    const url = URL.createObjectURL(new Blob([png], { type: "image/png" }));
    preview = url;
    return () => URL.revokeObjectURL(url);
  });

  async function choose() {
    const file = picker.files?.[0];
    if (!file) return;
    picker.value = "";
    busy = true;
    error = "";
    try {
      const limit = await ask<number>("picture_read_most");
      png = await ask<Uint8Array<ArrayBuffer>>("playlist_picture", new Uint8Array(await file.slice(0, limit).arrayBuffer()));
    } catch (e) {
      error = W.pictureError(e);
    } finally {
      busy = false;
    }
  }

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (!ready) return;
    busy = true;
    error = "";
    try {
      await ask("save_playlist", original, name, png);
      library.changed();
      refreshPlaylistSearch();
      if (ui.editingPlaylist === edit) ui.editingPlaylist = null;
      ui.say(W.playlistSaved);
    } catch (e) {
      if (!(e instanceof Elsewhere)) error = W.playlistChangeFailed(e);
    } finally {
      busy = false;
    }
  }
</script>

<dialog class="menu card" bind:this={dialog} oncancel={(e) => busy && e.preventDefault()} onclose={() => (ui.editingPlaylist = null)}>
  <form class="body" onsubmit={save}>
    <h2>{W.editPlaylist}</h2>
    <button class="picture" type="button" disabled={!allowed || busy} onclick={() => picker.click()}>
      <span class="preview"><Cover src={preview ?? edit.head.cover} fallback="playlist" /></span>
      {#if allowed}{W.choosePicture}{/if}
    </button>
    <input class="field" bind:this={field} bind:value={name} disabled={busy} aria-label={W.playlistName} />
    <input type="file" hidden bind:this={picker} accept="image/png,image/jpeg,image/webp,image/gif" onchange={choose} />
    {#if error}<span role="alert">{error}</span>{/if}
    <div class="end">
      <button type="button" class="text-action" disabled={busy} onclick={() => dialog.close()}>{W.cancel}</button>
      <button class="text-action" disabled={!ready}>{W.save}</button>
    </div>
  </form>
</dialog>

<style>
  .picture { display: flex; align-items: center; gap: var(--gap-row); padding: 0; font-weight: 600; }
  .preview { width: 72px; }
</style>
