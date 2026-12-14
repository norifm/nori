<script lang="ts">
  // The Library hub entry: reopens the last Library section visited, or the profile's first offered chip
  // (All first where offered, else Albums or the first section available).
  import { ask } from "../rpc";
  import { route } from "../state/route.svelte";
  import { PLACES, sectionPage } from "../ui/TopPill.svelte";

  void ask<string>("library_sections").then((s) => {
    const offered = (JSON.parse(s) as string[]).filter((x) => x in sectionPage && !PLACES.includes(x));
    const target = offered.includes(route.librarySection) ? route.librarySection : offered[0];
    if (target) location.replace(sectionPage[target][0]);
  });
</script>
