<script lang="ts">
  import { onMount } from "svelte";
  import { ask, askShowing } from "../rpc";
  import { W } from "../words";

  let { url, edit, done, back }: { url: string; edit?: string; done: () => void; back: () => void } = $props();
  type Reply = { code?: string; url?: string; expired?: boolean; signedIn?: boolean };
  let shown = $state.raw<Reply>({});
  let failed = $state("");
  let open = true;

  async function connect() {
    failed = "";
    shown = {};
    try {
      const reply = await askShowing<Reply>("code_showing", [url, edit], (part) => (shown = part));
      if (!open || !reply) return;
      if (reply.signedIn) done();
      else failed = W.pairingRefused("Expired", true);
    } catch (error) {
      failed = W.signInFailed(error);
    }
  }

  onMount(() => {
    void connect();
    return () => {
      open = false;
      void ask("code_cancel");
    };
  });
</script>

<div class="quick">
  <h2>{W.quickConnect}</h2>
  {#if failed}
    <p class="error">{failed}</p>
    <button class="pill" type="button" onclick={connect}>{W.syncNewCode}</button>
  {:else if shown.code}
    <p>{W.quickConnectHow}</p>
    <strong>{shown.code}</strong>
    <a class="pill" href={shown.url} target="_blank" rel="noreferrer">{W.jellyfin}</a>
  {:else}
    <p>{W.connecting}</p>
  {/if}
  <button class="text-action" type="button" onclick={back}>{W.back}</button>
</div>

<style>
  .quick {
    display: grid;
    gap: var(--gap-row);
    text-align: center;
  }
  strong {
    font-size: 32px;
    letter-spacing: 0.1em;
    user-select: all;
  }
</style>
