<script lang="ts">
  import { slide } from "svelte/transition";
  // The jam over the queue: its row, a note when there is something to know, and who and what waits for an answer.
  // Its people, settings and invite open over the page (JamSheet).
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";
  import JamRow from "./JamRow.svelte";
  import JamWaiting from "./JamWaiting.svelte";
  import Knocks from "./Knocks.svelte";
  import { motion, still } from "./motion";

  const j = $derived(remote.jam);
  const along = $derived(j?.guest ? (j.listening === "HostOff" ? W.jamHostOff : j.listening === "Refused" ? W.jamRefused : "") : "");
  const fold = (node: Element) => slide(node, { duration: still() ? 0 : motion.moveMs });
  $effect(() => void remote.read());
</script>

{#if j?.guest || j?.hosting}
  <div class="jam-head" id="jam" transition:fold>
    <JamRow />
    {#if j.guest && remote.nativeInvite}
      <button class="pill small quiet" id="jam-native" onclick={() => (location.href = remote.nativeInvite)}>{W.openInNori}</button>
    {/if}
    <div class="inset">
      {#if along}<p class="sub">{along}</p>{/if}
      {#if j.note}<p class="sub" id="jam-note">{W.jamNote(j.note)}</p>{/if}
      <Knocks />
      <JamWaiting />
    </div>
  </div>
{/if}

<style>
  .jam-head {
    display: flex;
    flex-direction: column;
    flex: none;
    padding-bottom: 8px;
  }
  .inset {
    padding: 0 8px;
  }
  .pill {
    align-self: center;
    margin: 4px 0;
  }
  .sub {
    margin: 4px 0;
  }
</style>
