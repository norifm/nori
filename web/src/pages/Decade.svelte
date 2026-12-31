<script lang="ts">
  // A decade's page: its albums, artists or songs (ScopePage).
  import { W } from "../words";
  import ScopePage from "../ui/ScopePage.svelte";

  let { start }: { start: number } = $props();
  const asks = () => ({ kind: "decade" as const, start });
</script>

<ScopePage top="decade" title={W.decade(start)} {asks} kind="Songs" id="" />
