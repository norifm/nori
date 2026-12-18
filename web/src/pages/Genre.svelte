<script lang="ts">
  // A genre's page: its albums, artists or songs (ScopePage).
  import ScopePage from "../ui/ScopePage.svelte";

  let { name }: { name: string } = $props();
  const asks = () => ({ kind: "genre", name });
</script>

<ScopePage top="genre" title={name} {asks} kind="Genre" id={name} />
