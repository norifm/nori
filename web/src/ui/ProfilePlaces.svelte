<script lang="ts">
  // A profile's Move to group: each group it can go into (`profile_places`), with the group's circle, then
  // No group, with its own, where it is in one. A click moves it there and closes the sheet.
  import type { Profile, ProfilePlace } from "../state/types";
  import { W } from "../words";
  import ProfileMark from "./ProfileMark.svelte";

  let { profile, places, pick, close }: { profile: Profile; places: ProfilePlace[]; pick: (group: string | null) => void; close: () => void } = $props();
  let dialog = $state<HTMLDialogElement>();
  $effect(() => {
    dialog?.showModal();
  });

  const labelOf = (p: Profile) => p.label || (p.kind === "local" ? W.local : W.subsonic);
</script>

<dialog class="menu card" id="profile-places" bind:this={dialog} onclose={close}>
  <div class="body">
    <h2>{W.moveToGroup}</h2>
    <div class="group">
      {#each places as to (to.group ?? "")}
        {@const shown = to.profile ?? profile}
        <button
          class="group-row"
          data-place={to.group ?? ""}
          onclick={() => {
            close();
            pick(to.group);
          }}
        >
          <ProfileMark icon={shown.icon} letter={shown.letter} kind={shown.kind} picture={shown.picture} />
          <span class="words"><span>{to.profile ? labelOf(to.profile) : W.noGroup}</span></span>
        </button>
      {/each}
    </div>
    <div class="end"><button type="button" class="text-action" onclick={close}>{W.cancel}</button></div>
  </div>
</dialog>
