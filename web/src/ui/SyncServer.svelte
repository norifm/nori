<script lang="ts">
  // Use a sync server, its address and, on a server of one's own, its auth key, kept on Enter and when the
  // field is left; paired, the kept copy's switch. Your devices has it, the first run's last page, and Pair a
  // device.
  import { sync } from "../state/sync.svelte";
  import { W } from "../words";

  const v = $derived(sync.view);
  const kept = $derived(v?.server ?? "");
  const held = $derived(v?.authKey ?? "");
  const line = $derived(v?.on ? W.syncState(v.state, v.refused, v.retryMs) : "");
  let address = $state("");
  let key = $state("");
  /** What was typed as the auth key and is none. */
  let wrong = $state("");
  $effect(() => {
    address = kept;
  });
  $effect(() => {
    key = held;
  });
  async function keep() {
    if (address.trim() !== kept) await sync.server(address.trim());
  }
  async function keepKey() {
    const typed = key.trim();
    await keep();
    if (typed !== held) wrong = (await sync.authKey(typed)) ? "" : typed;
  }
</script>

{#if v}
  <div class="group" id="sync-server">
    <label class="group-row" data-setting="sync">
      <span class="words"><span>{W.syncOn}</span>{#if line}<span class="sub" id="sync-state">{line}</span>{/if}</span>
      <input type="checkbox" class="switch" aria-label={W.syncOn} checked={v.on} onchange={(e) => void sync.on(e.currentTarget.checked)} />
    </label>
    <label class="group-row stacked" class:off={!v.on}>
      <span class="name">{W.syncServer}</span>
      <input class="plain" type="url" id="sync-address" placeholder={W.syncServerOwn} disabled={!v.on} bind:value={address} onchange={() => void keep()} onkeydown={(e) => e.key === "Enter" && void keep()} />
    </label>
    {#if address.trim()}
      <label class="group-row stacked" class:off={!v.on}>
        <span class="name">{W.syncAuthKey}</span>
        <input class="plain" type="text" id="sync-auth-key" placeholder={W.syncAuthKeyPlaceholder} autocomplete="off" autocapitalize="characters" spellcheck="false" disabled={!v.on} bind:value={key} onchange={() => void keepKey()} onkeydown={(e) => e.key === "Enter" && void keepKey()} />
        {#if wrong && key.trim() === wrong}<span class="error" id="sync-auth-key-wrong">{W.syncAuthKeyWrong}</span>{/if}
      </label>
    {/if}
    {#if v.paired}
      <label class="group-row">
        <span class="words"><span>{W.syncKeepCopy}</span><span class="sub">{W.syncKeepCopyDetail}</span></span>
        <input type="checkbox" class="switch" id="keep-copy" aria-label={W.syncKeepCopy} checked={v.keepsCopy} onchange={(e) => void sync.act("sync_keep_copy", e.currentTarget.checked)} />
      </label>
    {/if}
  </div>
{/if}

<style>
  .stacked {
    flex-direction: column;
    align-items: stretch;
    gap: 4px;
  }
  .name {
    font-size: 13px;
    color: var(--ink2);
  }
  .off {
    opacity: 0.5;
  }
  input:not(.switch) {
    all: unset;
    font-size: 15px;
  }
</style>
