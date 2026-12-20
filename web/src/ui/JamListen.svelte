<script lang="ts">
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  const jam = $derived(remote.jam);
</script>

{#if jam?.guest && jam.controls && jam.listening !== "Playing"}
  {#if jam.along && jam.listening === "Watching"}
    <button class="pill small listen-here" onclick={() => void remote.listen(true)}>
      <Icon name="sound-off" />{W.jamListenHere}
    </button>
  {:else}
    <span class="unavailable" title={jam.listening === "Refused" ? W.jamRefused : W.jamHostOff}>
      <Icon name="sound-off" />{W.jamListenUnavailable}
    </span>
  {/if}
{/if}

<style>
  .listen-here,
  .unavailable {
    margin-inline: auto;
  }
  .unavailable {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--ink2);
    font-size: 13px;
  }
  .unavailable :global(.icon) {
    width: 18px;
    height: 18px;
    flex: none;
  }
</style>
