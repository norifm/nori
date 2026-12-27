<script lang="ts">
  // What there is to know of the jam, under its row: why this guest hears nothing, that guests can't get the songs.
  // Joined by a link that nori itself can open, it offers that too.
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";

  const j = $derived(remote.jam);
  const along = $derived(j?.guest ? (j.listening === "HostOff" ? W.jamHostOff : j.listening === "Refused" ? W.jamRefused : "") : "");
</script>

{#if along}<p class="sub">{along}</p>{/if}
{#if j?.note}<p class="sub" id="jam-note">{W.jamNote(j.note)}</p>{/if}
{#if j?.guest && remote.nativeInvite}
  <button class="pill small quiet" id="jam-native" onclick={() => (location.href = remote.nativeInvite)}>{W.openInNori}</button>
{/if}

<style>
  .sub {
    margin: 4px 0;
  }
  .pill {
    align-self: center;
    margin: 4px 0;
  }
</style>
