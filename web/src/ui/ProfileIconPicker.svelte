<script lang="ts">
  // A profile's icon picked: every icon its circle can show, as the circle would draw it, five to a line in
  // the core's order, then the picture picked for it where it has one, the one shown ringed in the accent.
  // A click picks one and closes the card. The picture carries an × that takes it away (back to the letter);
  // the tile after them takes a picture file.
  import type { Profile, ProfileIcon } from "../state/types";
  import { W } from "../words";
  import Icon from "./Icon.svelte";
  import ProfileMark from "./ProfileMark.svelte";

  let { profile, icons, pick, picked, close }: { profile: Profile; icons: ProfileIcon[]; pick: (icon: ProfileIcon) => void; picked: (file: File) => void; close: () => void } = $props();
  let dialog = $state<HTMLDialogElement>();
  let file = $state<HTMLInputElement>();
  $effect(() => dialog?.showModal());
  const shown = $derived<ProfileIcon[]>(profile.own ? [...icons, "Picture"] : icons);
</script>

<dialog class="card" id="profile-icons" bind:this={dialog} onclose={close}>
  <h2>{W.profileIcon}</h2>
  <div class="icons">
    <div class="radios" role="radiogroup" aria-label={W.profileIcon}>
      {#each shown as icon (icon)}
        {@const on = icon === profile.icon}
        {@const called = icon === "Provider" && profile.kind !== "subsonic" ? (["local", "jellyfin"].includes(profile.kind) ? W.provider(profile.kind) : profile.label) : (W.profileIcons[icon] ?? icon)}
        <div class="tile">
          <button
            class="pick"
            class:on
            role="radio"
            aria-checked={on}
            aria-label={called}
            title={called}
            data-icon={icon}
            onclick={() => {
              if (!on) pick(icon);
              close();
            }}><ProfileMark {icon} letter={profile.letter} kind={profile.kind} picture={icon === "Letter" ? profile.account : profile.own} side={46} /></button
          >
          {#if icon === "Picture"}<button
              type="button"
              class="remove"
              id="remove-picture"
              aria-label={W.removePicture}
              title={W.removePicture}
              onclick={() => {
                pick("Letter");
                close();
              }}><Icon name="xmark" /></button
            >{/if}
        </div>
      {/each}
    </div>
    <button type="button" class="pick add" id="choose-picture" aria-label={W.choosePicture} title={W.choosePicture} onclick={() => file?.click()}><Icon name="media-image-plus" /></button>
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
    <button type="button" class="text-action" onclick={close}>{W.cancel}</button>
  </div>
</dialog>

<style>
  /* Five to a line in columns; the radios' cells take part in the same grid as the tile choosing a picture. */
  .icons {
    display: grid;
    grid-template-columns: repeat(5, 56px);
    justify-content: space-between;
    row-gap: 14px;
    padding: 6px 0;
  }
  .radios {
    display: contents;
  }
  .tile {
    position: relative;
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
  .pick:active {
    background: var(--press);
  }
  .pick.on {
    box-shadow: inset 0 0 0 2px var(--accent);
  }
  .add {
    color: color-mix(in srgb, var(--ink) 65%, transparent);
  }
  .add :global(.icon) {
    width: 24px;
    height: 24px;
  }
  /* The × sitting on the picture's ring. */
  .remove {
    position: absolute;
    top: -2px;
    right: -2px;
    display: grid;
    place-items: center;
    width: 22px;
    height: 22px;
    border-radius: 50%;
    background: var(--surface);
    box-shadow: inset 0 0 0 1px var(--hair);
    color: var(--ink);
  }
  .remove:hover {
    background: color-mix(in srgb, var(--ink) 8%, var(--surface));
  }
  .remove :global(.icon) {
    width: 14px;
    height: 14px;
  }
</style>
