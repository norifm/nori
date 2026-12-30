<script lang="ts">
  // Your devices, as Android's: this browser and its group's others with when each was last seen, Pair a
  // device, the sync server and the copy kept there, and Reset pairing, asked first. Not paired, one line
  // says what pairing is for over Pair a device. A browser runs no plugins, so it lists none that profiles need.
  import { ask } from "../rpc";
  import { type DeviceNames, sync } from "../state/sync.svelte";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Icon from "../ui/Icon.svelte";
  import { kindGlyph } from "../ui/OutputButton.svelte";
  import Page from "../ui/Page.svelte";
  import SyncServer from "../ui/SyncServer.svelte";

  void sync.read();
  const v = $derived(sync.view);
  const now = $derived.by(() => (void v, Date.now()));

  /** Pair a device, once the server picked is one. */
  async function pair() {
    sync.pairing = await sync.server.keep();
  }

  /** Reset pairing, asked first. */
  async function askReset() {
    if (!(await ask<string | null>("sync_reset_notice"))) return;
    if (await ui.confirm(W.syncResetTitle, W.syncResetText, W.syncResetConfirm)) await sync.act("sync_reset");
  }

  /** Asks what to call `d`, this browser or another; another one's dialog can unpair it too. */
  async function rename(d: DeviceNames, name: string, other: boolean) {
    const typed = await ui.rename(name, d, other ? () => void unpair(d.device, name) : undefined);
    if (typed === null) return;
    await ask<boolean>("sync_rename_device", d.device, typed);
    await sync.read();
  }

  async function unpair(device: string, name: string) {
    if (!(await ui.confirm(W.syncRemoveTitle(name), sync.view?.authKey ? W.syncRemoveNoteAuthKey : W.syncRemoveNote, W.syncResetConfirm))) return;
    if (!(await ask<boolean>("sync_remove_device", device))) ui.say(W.syncRemoveFailed);
    await sync.read();
  }
</script>

{#snippet pencil()}<span class="pencil" role="img" aria-label={W.rename}><Icon name="edit-pencil" /></span>{/snippet}

<Page title={W.yourDevices} back narrow ready={!!v}>
  {#if v}
    {#if !v.paired}
      <p class="alone" id="not-paired">{W.syncNotPaired}</p>
      <button class="pill" id="pair-device" disabled={!v.on} onclick={() => void pair()}><Icon name="plus" />{W.syncPair}</button>
    {:else}
      <div class="group-label">{W.syncSectionDevices}</div>
      <div class="group" id="your-devices">
        <button class="group-row" disabled={!v.on || !v.me} onclick={() => v.me && void rename(v.me, v.name, false)}><Icon name="computer" /><span class="words"><span>{v.name}</span><span class="sub">{W.syncThisDevice}</span></span>{@render pencil()}</button>
        {#each v.devices as d (d.device)}
          <button class="group-row" disabled={!v.on} onclick={() => void rename(d, d.name, true)}><Icon name={kindGlyph[d.kind] ?? "computer"} /><span class="words"><span>{d.name}</span><span class="sub">{W.syncSeen(d.lastMs, d.online, now)}</span></span>{@render pencil()}</button>
        {/each}
        <button class="group-row" id="pair-device" disabled={!v.on} onclick={() => (sync.pairing = true)}><Icon name="plus" /><span class="words">{W.syncPair}</span></button>
      </div>
    {/if}
    {#if v.paired && v.devices.length}
      <div class="group reset">
        <button class="group-row" id="reset-pairing" onclick={() => void askReset()}><Icon name="log-out" /><span class="words">{W.syncReset}</span></button>
      </div>
    {/if}
    <div class="group-label">{W.syncSectionServer}</div>
    <SyncServer />
  {/if}
</Page>

<style>
  .alone {
    margin: 8px 0 0;
    color: var(--ink2);
  }
  .pill {
    width: 100%;
    margin: 12px 0;
  }
  .reset {
    margin-top: 8px;
  }
  .pencil {
    color: var(--ink2);
  }
  .pencil :global(.icon) {
    width: 20px;
    height: 20px;
  }
</style>
