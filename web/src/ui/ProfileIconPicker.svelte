<script lang="ts">
  // A profile's icon picked: every icon its circle can show, as the circle would draw it, four to a line in
  // the core's order, then the picture picked for it where it has one, the one shown ringed in the accent.
  // A click picks one and closes the card. Choose picture takes a picture file; Remove picture goes back
  // to the letter.
  import type { Profile, ProfileIcon } from "../state/types";
  import { W } from "../words";
  import ProfileMark from "./ProfileMark.svelte";

  let { profile, icons, pick, picked, close }: { profile: Profile; icons: ProfileIcon[]; pick: (icon: ProfileIcon) => void; picked: (file: File) => void; close: () => void } = $props();
  let dialog = $state<HTMLDialogElement>();
  let file = $state<HTMLInputElement>();
  $effect(() => dialog?.showModal());
  const shown = $derived<ProfileIcon[]>(profile.own ? [...icons, "Picture"] : icons);
</script>

<dialog class="card" id="profile-icons" bind:this={dialog} onclose={close}>
  <h2>{W.profileIcon}</h2>
  <div class="icons" role="radiogroup" aria-label={W.profileIcon}>
    {#each shown as icon (icon)}
      {@const on = icon === profile.icon}
      <button
        class="pick"
        class:on
        role="radio"
        aria-checked={on}
        aria-label={W.profileIcons[icon] ?? icon}
        title={W.profileIcons[icon] ?? icon}
        data-icon={icon}
        onclick={() => {
          if (!on) pick(icon);
          close();
        }}><ProfileMark {icon} letter={profile.letter} kind={profile.kind} picture={profile.own} side={46} /></button
      >
    {/each}
  </div>
  <input
    type="file"
    accept="image/*"
    hidden
    bind:this={file}
    onchange={(e) => {
      const f = e.currentTarget.files?.[0];
      if (f) picked(f);
      close();
    }}
  />
  <div class="end">
    <button type="button" class="text-action" id="choose-picture" onclick={() => file?.click()}>{W.choosePicture}</button>
    {#if profile.own}<button
        type="button"
        class="text-action"
        id="remove-picture"
        onclick={() => {
          pick("Letter");
          close();
        }}>{W.removePicture}</button
      >{/if}
    <button type="button" class="text-action" onclick={close}>{W.cancel}</button>
  </div>
</dialog>

<style>
  .icons {
    display: grid;
    grid-template-columns: repeat(4, 56px);
    justify-content: space-between;
    row-gap: 14px;
    padding: 6px 0;
  }
  /* The ring round the mark: a hairline, or the accent on the one shown. */
  .pick {
    display: grid;
    place-items: center;
    width: 56px;
    height: 56px;
    border-radius: 50%;
    box-shadow: inset 0 0 0 1px var(--hair);
  }
  .pick:hover {
    background: var(--hover);
  }
  .pick.on {
    box-shadow: inset 0 0 0 2px var(--accent);
  }
</style>
