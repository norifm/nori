<script lang="ts">
  // A profile's mark on a circle, as its icon says: its letter, its provider's mark (a server's glyph, a
  // folder for local files, people for a group), one of Iconoir's faces, or the picture picked for it
  // (`picture`, its name), on the bare circle while it is read and as its letter where it can't be.
  // `side` its width, px.
  import { holdPicture, pictureUrl } from "../state/pictures.svelte";
  import type { ProfileIcon } from "../state/types";
  import Icon from "./Icon.svelte";

  let { icon, letter, kind = "subsonic", picture = null, side = 40 }: { icon: ProfileIcon; letter: string; kind?: string; picture?: string | null; side?: number } = $props();
  const glyphs: Record<Exclude<ProfileIcon, "Letter" | "Picture">, string> = {
    Provider: "server",
    Sing: "emoji-sing-right",
    Surprise: "emoji-surprise-alt",
    Talking: "emoji-talking-happy",
    LookUp: "emoji-look-up",
    Satisfied: "emoji-satisfied",
    Think: "emoji-think-right",
  };
  $effect(() => {
    if (icon === "Picture" && picture) return holdPicture(picture);
  });
  const url = $derived(icon === "Picture" && picture ? pictureUrl(picture) : null);
</script>

<span class="mark" style:--side="{side}px" data-icon={icon}
  >{#if icon === "Picture" && url}<img src={url} alt="" />{:else if icon === "Picture" && url === undefined}{:else if icon === "Letter" || icon === "Picture"}{letter}{:else}<Icon name={icon === "Provider" && kind === "local" ? "folder" : icon === "Provider" && kind === "group" ? "community" : glyphs[icon]} />{/if}</span
>

<style>
  .mark {
    display: inline-grid;
    place-items: center;
    flex: none;
    width: var(--side);
    height: var(--side);
    border-radius: 50%;
    overflow: hidden;
    background: color-mix(in srgb, var(--ink) 10%, var(--surface));
    color: var(--ink);
    font-size: calc(var(--side) * 0.42);
    line-height: 1;
    font-weight: 600;
  }
  .mark :global(.icon) {
    width: calc(var(--side) * 0.6);
    height: calc(var(--side) * 0.6);
  }
  img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
</style>
