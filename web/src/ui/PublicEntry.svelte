<script lang="ts">
  // The hosted player has no music server of its own. Only request a pairing code when asked.
  import { tick } from "svelte";
  import { sync } from "../state/sync.svelte";
  import { W } from "../words";
  import AddProfile from "./AddProfile.svelte";
  import { describedHint } from "./hints";
  import Icon from "./Icon.svelte";
  import JoinJam from "./JoinJam.svelte";
  import wordmark from "../../../docs/brand/nori-wordmark.svg?raw";

  let { busy, failed, local, added, joined, pasteJam }: {
    busy: boolean;
    failed: string;
    local: () => void;
    added: () => void;
    joined: () => void;
    pasteJam: (link: string) => void;
  } = $props();

  let dialog = $state<"server" | "jam" | null>(null);
  let jamButton: HTMLButtonElement;
  function showJam() {
    void sync.read();
    dialog = "jam";
  }
  async function closeJam() {
    dialog = null;
    await tick();
    jamButton?.focus();
  }

  function pasted(e: ClipboardEvent) {
    if (busy || dialog || e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
    if (sync.pairing && sync.view?.pairing !== "Code" && sync.view?.pairing !== "Refused") return;
    const link = e.clipboardData?.getData("text/plain").trim();
    if (!link || !/^https?:\/\/[^\s#]+\/jam#/.test(link)) return;
    e.preventDefault();
    pasteJam(link);
  }
</script>

<svelte:window onpaste={pasted} />

<main aria-label={W.appName} inert={dialog === "jam"}>
  <div class="entry">
    <h1 aria-label={W.appName}>{@html wordmark}</h1>
    <button class="pill quiet" id="entry-source" aria-haspopup="dialog" {...describedHint(W.serverSignIn)} disabled={busy} onclick={() => (dialog = "server")}>
      <Icon name="server" />{W.entryServer}
    </button>
    <div class="group">
      <button class="group-row" id="entry-local" disabled={busy} onclick={local}>
        <Icon name="folder" /><span class="words">{busy ? W.readingFolder : W.local}</span><Icon name="nav-arrow-right" />
      </button>
      <button class="group-row" id="entry-pair" disabled={busy} onclick={() => (sync.pairing = true)}>
        <Icon name="smartphone-device" /><span class="words">{W.syncPair}</span><Icon name="nav-arrow-right" />
      </button>
      <button class="group-row" id="entry-jam" disabled={busy} bind:this={jamButton} onclick={showJam}>
        <Icon name="community" /><span class="words">{W.jamJoinTitle}</span><Icon name="nav-arrow-right" />
      </button>
    </div>
    {#if failed}<p class="error" role="alert">{failed}</p>{/if}
  </div>
</main>

{#if dialog === "server"}
  <AddProfile signIn close={() => (dialog = null)} {added} />
{:else if dialog === "jam"}
  <JoinJam close={closeJam} {joined} />
{/if}

<style>
  main {
    display: flex;
    height: 100dvh;
    overflow-y: auto;
    padding: calc(var(--gap-section) + env(safe-area-inset-top)) var(--gutter) calc(var(--gap-section) + env(safe-area-inset-bottom));
  }
  .entry {
    width: min(320px, 100%);
    margin: auto;
    text-align: center;
  }
  h1 :global(svg) {
    display: block;
    width: 88px;
    margin: 0 auto calc(var(--gap-section) + var(--gap-tight));
  }
  .pill {
    width: 100%;
    min-height: 44px;
    font-size: 14px;
    font-weight: 500;
    padding-block: var(--gap-tight);
    margin-bottom: var(--gap-row);
    white-space: normal;
    text-wrap: balance;
  }
  .pill:hover:enabled { background: var(--press); }
  .group-row {
    font-size: 14px;
    min-height: 51px;
  }
  .group-row:focus-visible {
    outline-offset: -3px;
    border-radius: var(--r-tile);
  }
</style>
