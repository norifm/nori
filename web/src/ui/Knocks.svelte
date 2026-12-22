<script lang="ts">
  // Who knocks at the jam under Ask me first, for the host and its admins to let in or turn away: over the
  // queue, and with the people in the devices pane.
  import { ask } from "../rpc";
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  const admit = (member: string, accept: boolean) => void remote.act(() => ask("jam_admit", member, accept));
</script>

{#each remote.jam?.knocking ?? [] as m (m.id)}
  <div class="knock">
    <Icon name="user" />
    <span class="who">{W.jamKnocking(m.name)}</span>
    <button class="glyph" aria-label={W.decline} title={W.decline} onclick={() => admit(m.id, false)}><Icon name="xmark" /></button>
    <button class="glyph solid" aria-label={W.jamLetIn} title={W.jamLetIn} onclick={() => admit(m.id, true)}><Icon name="check" /></button>
  </div>
{/each}

<style>
  .knock {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 4px 0;
  }
  .who {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .glyph {
    width: 40px;
    height: 40px;
  }
  .glyph :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .glyph.solid {
    background: var(--ink);
    color: var(--page);
  }
</style>
