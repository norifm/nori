<script lang="ts">
  // A link to a song, album or playlist (`share`): how long it stays open, whether whoever opens it may
  // download and whether it opens in nori, then the link, copied.
  import { ask } from "../rpc";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import { choices } from "./choices";
  import { copyLink } from "./copyLink";
  import { underline } from "./underline";
  import Cover from "./Cover.svelte";

  const LASTS = ["Day", "Week", "Month", "Year"];
  let dialog = $state<HTMLDialogElement>();
  const s = $derived(ui.sharing!);
  let lasts = $state("Year");
  let downloads = $state(false);
  // As the sheet was last left; on until the core says.
  let inNori = $state(true);
  void ask("share_in_nori").then((on) => (inNori = on));
  let busy = $state(false);
  let made = $state<string>();
  // The dialog itself takes the first focus, so no choice opens looking pressed.
  $effect(() => {
    dialog?.showModal();
    dialog?.focus();
  });
  const close = () => (ui.sharing = null);

  async function share() {
    busy = true;
    try {
      // A retry only copies the same link. Asking the server again would create a second share.
      const link = made ?? await ask("share", s.source ?? null, s.kind, s.id, s.title, lasts, downloads, inNori);
      if (await copyLink(link)) {
        ui.say(W.linkCopied);
        close();
      } else {
        made = link;
      }
    } catch {
      ui.say(W.shareFailed);
    } finally {
      busy = false;
    }
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
<dialog class="card" id="share" tabindex="-1" bind:this={dialog} onclose={close} onclick={(e) => e.target === dialog && close()} aria-label={W.share}>
  <header class="head">
    <span class="art"><Cover src={s.cover || undefined} fallback={s.kind === "Playlist" ? "playlist" : undefined} /></span>
    <span class="words">
      <span class="title clip">{s.title}</span>
      {#if s.line}<span class="sub clip">{s.line}</span>{/if}
    </span>
  </header>
  {#if made}
    <p role="status">{W.copyLinkFailed}</p>
    <input class="field" readonly value={made} aria-label={W.copyLink} onfocus={(e) => e.currentTarget.select()} />
  {:else}
    <h3 class="group-label label">{W.shareLasts}</h3>
    <div class="choices lasts" use:choices={LASTS.map((l) => W.shareLastsChoice[l])} use:underline={lasts}>
      {#each LASTS as l (l)}
        <button type="button" class="chip" disabled={busy} class:on={l === lasts} aria-pressed={l === lasts} data-share-lasts={l} onclick={() => (lasts = l)}><span>{W.shareLastsChoice[l]}</span></button>
      {/each}
    </div>
    <div class="group">
      <label class="group-row">
        <span class="words">{W.shareDownloads}</span>
        <input type="checkbox" class="switch" id="share-downloads" disabled={busy} bind:checked={downloads} />
      </label>
      <label class="group-row">
        <span class="words">{W.openInNori}</span>
        <input type="checkbox" class="switch" id="share-in-nori" disabled={busy} bind:checked={inNori} />
      </label>
    </div>
  {/if}
  <div class="end">
    <button type="button" class="text-action" onclick={close}>{made ? W.close : W.cancel}</button>
    <button type="button" class="pill small" id="share-link" disabled={busy} onclick={() => void share()}>{W.copyLink}</button>
  </div>
</dialog>

<style>
  /* Holding the first focus, the card itself draws no ring. */
  #share:focus-visible {
    outline: none;
  }
  /* Everything shares the card's edges. Blocks stand 16 px apart (the card's 10 px gap and 6), a label
     8 px over its choices. */
  .head {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-bottom: 6px;
  }
  .art {
    width: 52px;
    flex: none;
  }
  .words {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .title {
    font-weight: 600;
  }
  .label {
    margin: 0 0 -2px;
  }
  .lasts {
    margin-bottom: 6px;
  }
  /* Under a pill the card keeps its full padding, which a row of text actions would make up itself. */
  .end {
    align-items: center;
    margin: 6px 0 calc(var(--pad-dialog) - var(--pad-foot));
  }
  /* As tall as the pill beside it, so the row is the pill's height. */
  .end .text-action {
    min-height: 34px;
  }
</style>
