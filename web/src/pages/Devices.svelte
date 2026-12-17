<script lang="ts">
  // Your devices, as Android's: this browser and its group's others with when each was last seen, Pair a
  // device, the sync server's switch and address, the kept copy, and Reset pairing, asked first. Not paired,
  // one line says so over Pair a device. A browser runs no plugins, so it lists none that profiles need.
  import { ask } from "../rpc";
  import { sync } from "../state/sync.svelte";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import SyncServer from "../ui/SyncServer.svelte";

  void sync.read();
  const v = $derived(sync.view);
  // The notice after the update that left octo-fiesta's relay, once.
  let moved = $state<string | null>(null);
  void ask<string | null>("moved_notice").then((n) => (moved = n));
  const now = $derived.by(() => (void v, Date.now()));

  /** Reset pairing, asked first, naming the profiles whose sign-ins the other devices hold. */
  async function askReset() {
    const n = await ask<string | null>("sync_reset_notice");
    if (!n) return;
    const { signedIn } = JSON.parse(n) as { others: number; signedIn: string[] };
    if (await ui.confirm(W.syncResetTitle, W.syncResetText(signedIn), W.syncResetConfirm)) await sync.act("sync_reset");
  }

  async function unpair(device: string, name: string) {
    if (!(await ui.confirm(W.syncRemoveTitle(name), W.syncRemoveNote, W.syncResetConfirm))) return;
    if (!(await ask<boolean>("sync_remove_device", device))) ui.say(W.syncRemoveFailed);
    await sync.read();
  }
</script>

<Page title={W.yourDevices} back narrow ready={!!v}>
  {#if v}
    {#if moved}
      <div class="group moved" id="moved-notice">
        <div class="group-row">
          <span class="words"><span>{W.syncMoved}</span><span class="sub">{moved === "AlreadyPaired" ? W.syncMovedGroup : W.syncMovedPair}</span></span>
          <button class="glyph" aria-label={W.close} title={W.close} onclick={() => (moved = null)}><Icon name="xmark" /></button>
        </div>
      </div>
    {/if}
    {#if !v.paired}
      <p class="alone" id="not-paired">{W.syncNotPaired}</p>
      <button class="pill" id="pair-device" disabled={!v.on} onclick={() => (sync.pairing = true)}><Icon name="plus" />{W.syncPair}</button>
    {:else}
      <div class="group-label">{W.syncSectionDevices}</div>
      <div class="group" id="your-devices">
        <div class="group-row"><Icon name="computer" /><span class="words"><span>{W.syncThisDevice}</span><span class="sub">{W.syncState(v.state, v.refused, v.retryMs)}</span></span></div>
        {#each v.devices as d (d.device)}
          <div class="group-row"><Icon name="smartphone-device" /><span class="words"><span>{d.name}</span><span class="sub">{W.syncSeen(d.lastMs, d.online, now)}</span></span>
            <button class="text-action" disabled={!v.on} aria-label={W.syncRemoveTitle(d.name)} onclick={() => void unpair(d.device, d.name)}>{W.syncResetConfirm}</button>
          </div>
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
  .moved {
    margin-bottom: 8px;
  }
</style>
