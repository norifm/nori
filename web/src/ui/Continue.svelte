<script lang="ts">
  // The queue another device or app left on the server, offered under Home's title as Android and the desktop
  // offer it: the song, its queue position, Resume and a close. On a wide window it is three of the shelves'
  // columns wide, on their grid; on a phone it fills the page.
  // The core keeps it while it stands; taken or closed, that queue is not offered again.
  import { ask } from "../rpc";
  import { player } from "../state/player.svelte";
  import type { Song } from "../state/types";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import { foldAfterFade, go } from "./motion";

  type Offer = { songs: Song[]; index: number; positionMs: number };
  let offer = $state.raw<Offer | null>(null);
  /** Taken or closed here: an answer on its way does not bring it back. */
  let closed = false;
  const offered = (j: string) => {
    if (!closed) offer = JSON.parse(j);
  };
  // Asked each time Home is drawn, while nothing plays here: as the server last answered, so the card is
  // there with the page, then as it answers now.
  const shown = [player.playing, player.song?.key ?? null] as const;
  void ask<string>("queue_offer_kept", ...shown)
    .then(offered, () => {})
    .then(() => ask<string>("queue_offer", ...shown))
    .then(offered, () => {});
  /** The player's worker that holds the offer; none of them yet while the library's does. */
  let holder = $state(player.workers);
  // Another worker took over: it is told what the player shows and holds the offer from then on.
  $effect(() => {
    const now = player.workers;
    if (now === holder) return;
    void player.refresh()
      .then(() => ask<string>("queue_offer_kept", player.playing, player.song?.key ?? null))
      // Closed while no worker held it: this one does now, and keeps it closed.
      .then((j) => (closed ? void ask("queue_offer_close") : offered(j)), () => {})
      .then(() => (holder = now));
  });
  // Music started, or the player came to show the offered song: the core lets the offer go.
  $effect(() => {
    const here = player.song?.key ?? null;
    const playing = player.playing;
    if (offer && holder === player.workers) void ask<boolean>("queue_offer_still", here, playing).then((s) => !s && (offer = null));
  });
  const song = $derived(offer?.songs[offer.index]);

  function done() {
    closed = true;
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
  <div class="offer" out:foldAfterFade>
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="continue" out:go onclick={() => void take(o)} id="continue">
    <div class="art"><Cover src={song.cover} radius="0px" /></div>
    <div class="words">
      <span class="label">{W.continueLabel}</span>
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
  </div>
{/if}

<style>
  .offer {
    margin-bottom: 18px;
  }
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
    mask-image: linear-gradient(to right, black 55%, transparent);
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
  /* The shelves' own columns (Shelf.svelte), so its edges stand on their cards'. */
  @media (min-width: 720px) {
    .offer {
      display: grid;
      grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
      column-gap: var(--grid-gap);
      /* Include the extra space above the first shelf in the collapsing slot. */
      margin-bottom: 32px;
      padding-top: 5px;
    }
    .continue {
      grid-column: span 3;
      height: 124px;
    }
    .art {
      width: 124px;
    }
    .close {
      top: 2px;
      right: 2px;
    }
  }
</style>
