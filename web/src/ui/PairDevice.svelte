<script lang="ts">
  // Pair a device, as Android's and the desktop's: in no group, this browser's code shows at once (the QR
  // code, how long it works, Copy link, a new one once it ran out); with profiles to give,
  // it takes another device's pasted link. The other device's yes comes here as a question: who and how many
  // sign-ins, the three words, the group it leaves and, at a first pairing, the encrypted copy; the new
  // device is asked to join that device's group, with the same words. A browser has
  // no local network, so no device waiting nearby is listed. Closing stops a pairing that did not finish.
  import { untrack } from "svelte";
  import { ask } from "../rpc";
  import { sync } from "../state/sync.svelte";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import { copyLink } from "./copyLink";
  import Icon from "./Icon.svelte";
  import SyncServer from "./SyncServer.svelte";
  import wordmark from "../../../docs/brand/nori-wordmark.svg?raw";

  let { launch, pasteJam }: { launch?: (to: "jam" | "source") => void; pasteJam?: (link: string) => void } = $props();
  function pasted(e: ClipboardEvent) {
    if (!pasteJam || e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
    if (v?.pairing !== "Code" && v?.pairing !== "Refused") return;
    const link = e.clipboardData?.getData("text/plain").trim();
    if (!link || !/^https?:\/\/[^\s#]+\/jam#/.test(link)) return;
    e.preventDefault();
    pasteJam(link);
  }

  const v = $derived(sync.view);
  async function switchTo(to: "jam" | "source") {
    await sync.act("sync_cancel");
    launch?.(to);
  }
  let opened = $state(false);
  let side = $state<"Show" | "Take">("Show");
  let link = $state("");
  let keep = $state(true);
  let copy = $state<"ready" | "copied" | "manual">("ready");
  /** The sync server's fields are shown: this browser may join by its owner's server alone. */
  let own = $state(false);
  let dialog = $state<HTMLDialogElement>();
  $effect(() => {
    dialog?.showModal();
    dialog?.focus();
  });
  /** The code shown last: it stays while the new device waits on after a key that did not fit. */
  let shown = $state<string | null>(null);
  /** The short code to type, shown with it; a new one comes after every attempt. */
  let shownShort = $state<string | null>(null);
  let qr = $state<{ size: number; dark: string } | null>(null);

  // What this browser keeps is the answer each confirmation starts from.
  const asks = $derived(v?.pairing === "Confirm");
  $effect(() => {
    if (asks) keep = untrack(() => sync.view?.keepsCopy ?? true);
  });

  /** Opens on the side the core says, taking up a pairing under way. */
  async function open() {
    const now = await sync.read();
    if (!launch && !sync.pairing) return;
    side = now.opens;
    if (!["Code", "Confirm", "Join", "Waiting", "Starting"].includes(now.pairing))
      await sync.act(side === "Show" ? "sync_code" : "sync_cancel");
    opened = true;
  }
  void open();

  async function choose(to: "Show" | "Take") {
    if (to === side) return;
    side = to;
    shown = null;
    shownShort = null;
    link = "";
    await sync.act(to === "Show" ? "sync_code" : "sync_cancel");
  }

  async function take(e: SubmitEvent) {
    e.preventDefault();
    if (!link.trim()) return;
    keep = true;
    await sync.act("sync_take", link.trim());
  }

  function close() {
    if (launch) {
      if (v?.pairing === "Join" || v?.pairing === "Waiting" || v?.pairing === "Confirm")
        void sync.act("sync_cancel").then(open);
      return;
    }
    sync.pairing = false;
    void sync.act("sync_cancel");
  }

  $effect(() => {
    if (v?.pairing === "Code" && v.code) {
      shown = v.code;
      shownShort = v.short ?? null;
    }
  });
  $effect(() => {
    const code = shown;
    copy = "ready";
    qr = null;
    if (code) void ask<string>("qr", code).then((q) => {
      if (shown === code) qr = JSON.parse(q);
    });
  });
  async function copyCode() {
    const code = shown;
    if (!code) return;
    const ok = await copyLink(code);
    if (shown === code) copy = ok ? "copied" : "manual";
  }
  // Over: the new device says it is paired, the other hears the group's notice.
  $effect(() => {
    // The last pairing's result stays in the core until open() starts the next one.
    if (!opened) return;
    if (v?.pairing === "Paired") ui.say(W.syncPaired);
    if (v?.pairing === "Paired" || v?.pairing === "Sent") sync.pairing = false;
  });

  /** A refusal the new device goes on waiting after. */
  const waitsOn = $derived(side === "Show" && v?.pairing === "Refused" && (v.reason === "Tampered" || v.reason === "Spent") && !!shown);
  const refused = $derived(v?.pairing === "Refused" ? W.pairingRefused(v.reason ?? "", side === "Show", v.reason === "NoDevice" ? v.syncServer : v.serverRefused) : "");
  /** One square per dark module, as one path. */
  const path = (q: { size: number; dark: string }) => {
    let d = "";
    for (let i = 0; i < q.dark.length; i++) if (q.dark[i] === "1") d += `M${i % q.size} ${Math.floor(i / q.size)}h1v1h-1z`;
    return d;
  };
</script>

<svelte:window onpaste={pasted} onkeydown={(e) => launch && e.key === "Escape" && close()} />

{#if launch}
  <main class="scrim landing" aria-label={W.syncPair}>{@render sheet()}</main>
{:else}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
  <dialog class="scrim" bind:this={dialog} tabindex="-1" aria-label={W.syncPair} onclose={close} onclick={(e) => e.target === dialog && close()}>
    {@render sheet()}
  </dialog>
{/if}

{#snippet sheet()}
  <div class="sheet tinted" id="pair-sheet">
    <div class="body">
      {#if launch}<div class="brand">{@html wordmark}</div>{/if}
      <h2>{W.syncPair}</h2>
      {#if !launch && side === "Show" && !["Join", "Confirm", "Waiting"].includes(v?.pairing ?? "")}
        <button class="glyph quiet dismiss" aria-label={W.close} title={W.close} onclick={close}><Icon name="xmark" /></button>
      {/if}
      {#if v?.pairing === "Confirm" && v.confirm}
        {@const c = v.confirm}
        <!-- A browser with no profile yet gives none: the question names only the device. -->
        <h3 id="pair-confirm-title">{c.profiles === 0 ? `${W.syncPair} · ${c.name}` : W.syncConfirmTitle(c.name, c.profiles)}</h3>
        <p class="words" id="pair-words">{c.words.join("  ")}</p>
        <p class="sub check">{W.syncConfirmWords}</p>
        {#if c.leaves !== null}<p>{W.syncConfirmLeaves(c.name, c.leaves)}</p>{/if}
        {#if c.asksKeepCopy}
          <label class="keep" id="keep-copy">
            <span class="words-col"><span>{W.syncKeepCopy}</span><span class="sub">{W.syncKeepCopyDetail}</span></span>
            <input type="checkbox" class="switch" aria-label={W.syncKeepCopy} bind:checked={keep} />
          </label>
        {/if}
        <div class="buttons">
          <button type="button" class="pill small quiet" onclick={close}>{W.cancel}</button>
          <button type="button" class="pill small" id="pair-confirm" onclick={() => void sync.act("sync_confirm", keep)}>{W.syncPairAction}</button>
        </div>
      {:else if v?.pairing === "Join" && v.join}
        <h3 id="pair-join-title">{W.syncJoinTitle(v.join.name)}</h3>
        <p class="words" id="pair-words">{v.join.words.join("  ")}</p>
        <p class="sub check">{W.syncConfirmWords}</p>
        <div class="buttons">
          <button type="button" class="pill small quiet" onclick={close}>{W.cancel}</button>
          <button type="button" class="pill small" id="pair-join" onclick={() => void sync.act("sync_join")}>{W.syncJoinAction}</button>
        </div>
      {:else if v?.pairing === "Waiting" && v.waiting}
        <p class="sub" id="pair-waiting">{W.syncWaitingFor(v.waiting)}</p>
        <div class="buttons">
          <button type="button" class="pill small quiet" onclick={close}>{W.cancel}</button>
        </div>
      {:else}
        {#if v?.gives}
          <div class="sides" role="tablist">
            <button role="tab" class="chip" class:on={side === "Show"} aria-selected={side === "Show"} id="show-code" onclick={() => void choose("Show")}>{W.syncShowCode}</button>
            <button role="tab" class="chip" class:on={side === "Take"} aria-selected={side === "Take"} id="paste-link" onclick={() => void choose("Take")}>{W.syncTypeCode}</button>
          </div>
        {/if}
        {#if side === "Show"}
          {#if (v?.pairing === "Code" || waitsOn) && shown}
            {#if qr}
              <svg class="qr" id="pair-code" viewBox="-2 -2 {qr.size + 4} {qr.size + 4}" role="img" aria-label={W.syncLink}><rect x="-2" y="-2" width={qr.size + 4} height={qr.size + 4} fill="white" /><path d={path(qr)} fill="black" /></svg>
            {/if}
            {#if shownShort}<p class="short" id="pair-short" aria-label={shownShort.split("").join(" ")}>{shownShort}</p>{/if}
            {#if waitsOn}<p class="error edge">{refused}</p>{/if}
            <p class="sub edge">{#if launch}{W.settings} → {W.yourDevices} → {W.syncPair}<br />{/if}{shownShort ? W.syncCodeType : W.syncCodeLasts}</p>
            {#if copy === "manual"}
              <p class="sub" role="status">{W.copyLinkFailed}</p>
              <input class="field" readonly value={shown} aria-label={W.syncLink} onfocus={(e) => e.currentTarget.select()} />
            {/if}
            <button class="pill" id="copy-link" onclick={copyCode}>{copy === "copied" ? W.copied : W.copyLink}</button>
          {:else if v?.pairing === "Refused"}
            <p class="error" id="pair-refused">{refused}</p>
            <button class="pill" id="new-code" onclick={() => ((shown = null), (shownShort = null), void sync.act("sync_code"))}><Icon name="refresh" />{W.syncNewCode}</button>
          {:else}
            <p class="sub">{W.syncStarting}</p>
          {/if}
          {#if v && !v.paired}
            {#if own || v.ownServer}<SyncServer />
            {:else}<button class="text-action" id="own-server" onclick={() => (own = true)}>{W.syncOwnServer}</button>{/if}
          {/if}
        {:else}
          <form class="form" onsubmit={take}>
            <label class="field">
              <Icon name="edit-pencil" />
              <!-- svelte-ignore a11y_autofocus -->
              <input id="pair-link" bind:value={link} placeholder={W.syncLink} aria-label={W.syncLink} autocomplete="off" autocapitalize="characters" spellcheck="false" autofocus />
            </label>
            {#if v?.pairing === "Starting"}<p class="sub">{W.syncStarting}</p>{/if}
            {#if refused}<p class="error edge" id="pair-refused">{refused}</p>{/if}
            <div class="buttons">
              <button type="button" class="pill small quiet" onclick={close}>{W.cancel}</button>
              <button class="pill small" id="pair-take" disabled={!link.trim()}>{W.syncPairAction}</button>
            </div>
          </form>
        {/if}
      {/if}
      {#if launch && !["Join", "Confirm", "Waiting"].includes(v?.pairing ?? "")}
        <button class="pill quiet" id="entry-jam" onclick={() => void switchTo("jam")}><Icon name="community" />{W.jamJoin}</button>
        <button class="text-action" id="entry-source" onclick={() => void switchTo("source")}>{W.addProfile}</button>
      {/if}
    </div>
  </div>
{/snippet}

<style>
  .scrim.landing {
    background: var(--page);
    padding: var(--gap-section) var(--gutter);
  }
  .landing .sheet { width: min(360px, 100%); margin: auto; }
  .landing .body { border: 0; padding: 0; gap: var(--gap-row); }
  .landing h2 { font-size: 22px; line-height: 28px; margin-bottom: var(--gap-tight); }
  .brand { color: var(--ink); margin: 0 auto var(--gap-section); }
  .brand :global(svg) { display: block; width: 90px; }
  .landing .qr { width: min(240px, 62vw, 37dvh); }
  .landing .sub { margin: var(--gap-tight) 0; }
  .landing .text-action { align-self: center; }
  dialog.scrim {
    max-width: none;
    max-height: none;
    width: 100%;
    height: 100dvh;
    margin: 0;
    border: 0;
    outline: none;
    background: transparent;
  }
  dialog.scrim::backdrop {
    background: var(--scrim);
    -webkit-backdrop-filter: blur(12px);
    backdrop-filter: blur(12px);
  }
  .scrim {
    position: fixed;
    inset: 0;
    display: flex;
    justify-content: center;
    align-items: flex-start;
    padding: min(64px, 8dvh) 16px 16px;
    overflow-y: auto;
  }
  .sheet {
    width: min(420px, 100%);
  }
  .body {
    position: relative;
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: 12px;
    padding: 20px 16px 16px;
    border-radius: 30px;
    background: var(--page);
    border: 1px solid var(--hair);
    color: var(--ink);
  }
  .dismiss {
    position: absolute;
    top: 7px;
    right: 6px;
  }
  h2 {
    margin: 0 32px;
    font: 700 17px/22px var(--font);
    text-align: center;
  }
  h3 {
    font: 600 15px/20px var(--font);
  }
  p {
    margin: 0;
  }
  .sub {
    font-size: 13px;
    color: var(--ink2);
    text-align: center;
  }
  /* The code alone is centered: the question over it and the line under it keep the edge. */
  .words {
    font: 600 20px/26px var(--font);
    text-align: center;
  }
  .sub.check,
  .sub.edge,
  .error.edge {
    text-align: start;
  }
  .sides {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 0 8px;
  }
  .sides .chip {
    max-width: 100%;
    height: auto;
    min-height: 40px;
    padding-block: 10px;
    white-space: normal;
    text-wrap: balance;
  }
  .sides .chip.on::after {
    top: calc(100% - 8px);
  }
  .qr {
    align-self: center;
    width: min(220px, 70vw);
    height: auto;
    border-radius: 8px;
  }
  /* The short code alone is centered, as the three words are. */
  .short {
    font: 600 24px/30px ui-monospace, "SF Mono", Menlo, Consolas, monospace;
    letter-spacing: 0.08em;
    text-align: center;
  }
  .keep {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .words-col {
    flex: 1;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: 14px;
  }
  .words-col .sub {
    text-align: left;
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .field {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 34px;
    padding: 0 10px;
    border-radius: 8px;
    border: 1px solid var(--hair);
    background: var(--surface);
  }
  .field:focus-within {
    border-color: var(--accent);
  }
  .field :global(.icon) {
    width: 18px;
    height: 18px;
    color: var(--ink2);
  }
  .field input {
    all: unset;
    flex: 1;
    min-width: 0;
    font-size: 13px;
  }
  .error {
    text-align: center;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
