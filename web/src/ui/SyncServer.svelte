<script lang="ts">
  // Where paired devices sync: with `toggle`, whether they do at all; nori's server or the user's own, whose
  // address and auth key open under it, kept on Enter and when a field is left; and the encrypted copy kept
  // there. Once other devices meet on a server, it alone is shown. Your devices has it, the first run's last
  // page, Pair a device and the sheet after the update.
  import { sync } from "../state/sync.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  let { toggle = true }: { toggle?: boolean } = $props();
  const v = $derived(sync.view);
  const draft = sync.server;
  const line = $derived(v?.on ? W.syncState(v.state, v.refused, v.retryMs) : "");
  const onEnter = (e: KeyboardEvent) => e.key === "Enter" && void draft.keep();
  /** The empty address of a server just picked takes the keys. */
  const first = (field: HTMLInputElement) => void (!draft.address && field.focus());
</script>

{#snippet pick(own: boolean, name: string, line: string)}
  <button class="group-row pick" id={own ? "sync-server-own" : "sync-server-nori"} aria-pressed={draft.own === own} disabled={v?.serverFixed} onclick={() => draft.own !== own && void draft.pick(own)}>
    <span class="words"><span>{name}</span>{#if line}<span class="sub">{line}</span>{/if}</span>
    <span class="check" class:on={draft.own === own}><Icon name="check" /></span>
  </button>
{/snippet}

{#if v}
  <div id="sync-server">
    {#if toggle}
      <div class="group">
        <label class="group-row" data-setting="sync">
          <span class="words"><span>{W.syncOn}</span>{#if line}<span class="sub" id="sync-state">{line}</span>{/if}</span>
          <input type="checkbox" class="switch" aria-label={W.syncOn} checked={v.on} onchange={(e) => void sync.on(e.currentTarget.checked)} />
        </label>
      </div>
    {/if}
    {#if v.on}
      <div class="group" id="sync-servers">
        {#if !v.serverFixed || !draft.own}{@render pick(false, W.syncServerNori, W.syncServerNoriDetail)}{/if}
        {#if !v.serverFixed || draft.own}{@render pick(true, W.syncServerMine, v.serverFixed ? (v.ownServer ?? "") : "")}{/if}
        {#if draft.own}
          {#if !v.serverFixed}
            <label class="group-row stacked">
              <span class="name">{W.syncServer}</span>
              <input type="text" inputmode="url" id="sync-address" placeholder="sync.example.com" autocomplete="off" autocapitalize="off" spellcheck="false" use:first bind:value={draft.address} oninput={() => (draft.noAddress = false)} onchange={() => void draft.keep()} onkeydown={onEnter} />
              {#if draft.noAddress}<span class="error" id="sync-address-wrong">{W.syncServerBad}</span>{/if}
            </label>
          {/if}
          <label class="group-row stacked">
            <span class="name">{W.syncAuthKey}</span>
            <input type="text" id="sync-auth-key" placeholder={W.syncAuthKeyPlaceholder} autocomplete="off" autocapitalize="characters" spellcheck="false" bind:value={draft.key} oninput={() => (draft.noKey = false)} onchange={() => void draft.keep()} onkeydown={onEnter} />
            {#if draft.noKey}<span class="error" id="sync-auth-key-wrong">{W.syncAuthKeyWrong}</span>{/if}
          </label>
        {/if}
      </div>
      {#if v.serverFixed}<p class="fixed">{W.syncServerFixed}</p>{/if}
      <div class="group">
        <label class="group-row">
          <span class="words"><span>{W.syncKeepCopy}</span><span class="sub">{W.syncKeepCopyDetail}</span></span>
          <input type="checkbox" class="switch" id="keep-copy" aria-label={W.syncKeepCopy} checked={v.keepsCopy} onchange={(e) => void sync.act("sync_keep_copy", e.currentTarget.checked)} />
        </label>
      </div>
    {/if}
  </div>
{/if}

<style>
  #sync-server {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .pick:disabled {
    opacity: 1;
    cursor: default;
  }
  .check {
    display: flex;
    color: var(--accent);
    visibility: hidden;
  }
  .check.on {
    visibility: visible;
  }
  .stacked {
    flex-direction: column;
    align-items: stretch;
    gap: 4px;
  }
  .name {
    font-size: 13px;
    color: var(--ink2);
  }
  .fixed {
    margin: 0;
    padding: 0 16px;
    font-size: 13px;
    color: var(--ink2);
  }
  input:not(.switch) {
    all: unset;
    font-size: 15px;
  }
</style>
