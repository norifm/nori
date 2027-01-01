<script lang="ts">
  // The Library hub entry: reopens the last Library section visited, or the profile's first offered chip
  // (All first where offered, else Albums or the first section available). A visitor has none: the page says
  // so and offers adding a profile.
  import { unpack } from "../records";
  import { ask } from "../rpc";
  import { remote } from "../state/remote.svelte";
  import { route } from "../state/route.svelte";
  import { W } from "../words";
  import Page from "../ui/Page.svelte";
  import { PLACES, sectionPage } from "../ui/TopPill.svelte";

  void ask("library_sections").then((s) => {
    const offered = (unpack(s) as string[]).filter((x) => x in sectionPage && !PLACES.includes(x));
    const target = offered.includes(route.librarySection) ? route.librarySection : offered[0];
    if (target) location.replace(sectionPage[target][0]);
  });
</script>

{#if remote.libraryWaits === "Profile"}<Page libraryPage title={W.library}>{""}</Page>{/if}
