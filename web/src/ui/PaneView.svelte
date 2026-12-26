<script lang="ts">
  // What a pane shows: the lyrics or the queue; `look` where (the lyrics' sizes).
  import type { Pane } from "../state/ui.svelte";
  import Lyrics from "./Lyrics.svelte";
  import Queue from "./Queue.svelte";

  let { pane, look = "phone" }: { pane: Pane; look?: "full" | "side" | "phone" } = $props();
</script>

{#if pane === "lyrics"}<Lyrics {look} />
{:else}<Queue />{/if}
