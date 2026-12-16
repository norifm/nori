<script lang="ts">
  import { feather } from "../state/coverLook";
  // The queue another device or app left on the server, offered at the top of Home as Android offers it:
  // the song, its saved position, Resume and a close.
  // The core keeps it while it stands; taken or closed, that queue is not offered again.
  import { ask } from "../rpc";
  import { player } from "../state/player.svelte";
  import type { Song } from "../state/types";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";

  type Offer = { songs: Song[]; index: number; positionMs: number };
  let offer = $state.raw<Offer | null>(null);
  // Asked each time Home is drawn, while nothing plays here: as the server last answered, so the card is
  // there with the page, then as it answers now.
  const shown = [player.playing, player.song?.key ?? null] as const;
  void ask<string>("queue_offer_kept", ...shown)
    .then((j) => (offer = JSON.parse(j)), () => {})
    .then(() => ask<string>("queue_offer", ...shown))
    .then((j) => (offer = JSON.parse(j)), () => {});
  // Music started, or the player came to show the offered song: the core lets the offer go.
  $effect(() => {
    const here = player.song?.key ?? null;
    const playing = player.playing;
    if (offer) void ask<boolean>("queue_offer_still", here, playing).then((s) => !s && (offer = null));
  });
  const song = $derived(offer?.songs[offer.index]);

  function done() {
    offer = null;
    void ask("queue_offer_close");
  }

  /** Plays the offer from its song and place; started here, in the click, for the sound card. */
  async function take(o: Offer) {
    done();
    await player.play(o.songs, o.index, false, "", "");
    await player.seek(o.positionMs);
  }
</script>

{#if offer && song}
  {@const o = offer}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="continue" onclick={() => void take(o)} id="continue">
    <div class="art" use:feather><Cover src={song.cover} radius="0px" /></div>
    <div class="words">
      <span class="label">{W.continueLabel}{#if o.positionMs >= 1000} · {W.time(o.positionMs)}{/if}</span>
      <span class="title">{song.title}</span>
      <span class="place clip">{W.offerPlace(song.artist, o.index + 1, o.songs.length)}</span>
      <button class="resume"><Icon name="play-solid" />{W.resume}</button>
    </div>
    <button
      class="close"
      aria-label={W.close}
      title={W.close}
      onclick={(e) => {
        e.stopPropagation();
        done();
      }}><Icon name="xmark" /></button
    >
  </div>
{/if}

<style>
  .continue {
    position: relative;
    display: flex;
    height: 122px;
    background: var(--surface);
    border-radius: var(--r-tile);
    overflow: hidden;
    width: 100%;
    min-width: 0;
    color: var(--ink);
    cursor: pointer;
  }
  .art {
    width: 122px;
    flex: none;
    mask-image: var(--art-fade);
  }
  .art :global(.cover) {
    height: 100%;
  }
  .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    padding: 9px 10px 0 6px;
  }
  .label {
    padding-right: 32px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    font-size: 11.5px;
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: color-mix(in srgb, var(--ink) 65%, transparent);
  }
  .title {
    padding-right: 16px;
    margin-top: 6px;
    font: 600 21px/24px var(--display);
    letter-spacing: -0.3px;
    display: -webkit-box;
    -webkit-line-clamp: 1;
    line-clamp: 1;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .place {
    margin-top: 2px;
    font-size: 13px;
    color: color-mix(in srgb, var(--ink) 70%, transparent);
  }
  .resume {
    margin-top: auto;
    align-self: flex-start;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 38px;
    padding: 0 14px 0 0;
    border-radius: 999px;
    color: var(--ink);
    font-size: 14px;
    font-weight: 600;
  }
  .resume :global(.icon) {
    width: 18px;
    height: 18px;
  }
  .close {
    position: absolute;
    top: 0;
    right: 0;
    width: 40px;
    height: 40px;
    display: grid;
    place-items: center;
    color: color-mix(in srgb, var(--ink) 60%, transparent);
  }
  .close :global(.icon) {
    width: 18px;
    height: 18px;
  }
  .resume:hover, .close:hover {
    opacity: 0.8;
  }
  @media (max-width: 410px) {
    .art {
      width: min(112px, 35%);
      align-self: stretch;
    }
    .title {
      font-size: 19px;
      line-height: 22px;
      padding-right: 0;
    }
  }
  /* Line up the offer with the heading and the first card on the shelf. */
  @media (min-width: 720px) {
    .continue {
      margin: 6px 0 0;
    }
    .close {
      top: 2px;
      right: 2px;
    }
  }
</style>
