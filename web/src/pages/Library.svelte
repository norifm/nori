<script lang="ts">
  // A phone's Library tab: the Library page with no chip chosen, its All view; a profile without All (no
  // favorites, no playlists) opens on its first chip.
  import { ask } from "../rpc";
  import { PLACES, sectionPage } from "../ui/TopPill.svelte";

  void ask<string>("library_sections").then((s) => {
    const first = (JSON.parse(s) as string[]).find((x) => x in sectionPage && !PLACES.includes(x));
    if (first) location.replace(sectionPage[first][0]);
  });
</script>
