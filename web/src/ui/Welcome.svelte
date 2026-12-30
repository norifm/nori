<script lang="ts" module>
  import { W } from "../words";

  /** A source's glyph and words, by its kind's id. */
  export const sourceWords: Record<string, { icon: string; readonly name: string; readonly about: string }> = {
    subsonic: { icon: "subsonic", get name() { return W.subsonic; }, get about() { return W.subsonicAbout; } },
    jellyfin: { icon: "jellyfin", get name() { return W.jellyfin; }, get about() { return W.jellyfinAbout; } },
    local: { icon: "folder", get name() { return W.local; }, get about() { return W.localAbout; } },
  };
</script>

<script lang="ts">
  // The first run, while the install has no profile: where the music is, any number of sources picked, then
  // Continue (the core's `WelcomeFlow`). A browser plays from nori's own kinds only, the core's list of them
  // (`sources`): a provider plugin can't run here. Pair a device brings another device's profiles instead.
  import Icon from "./Icon.svelte";

  let { sources, picked, toggle, next, pair }: { sources: string[]; picked: string[]; toggle: (source: string) => void; next: () => void; pair: () => void } = $props();
</script>

<div id="welcome" class="welcome">
  <div class="body">
    <h1 class:balanced={W.welcomeWhere.includes(" ")}>{W.welcomeWhere}</h1>
    <div class="group-label">{W.welcomeLibrary}</div>
    <div class="group">
      {#each sources.filter((id) => id in sourceWords).map((id) => ({ id, ...sourceWords[id] })) as s (s.id)}
        {@const on = picked.includes(s.id)}
        <button class="group-row" data-kind={s.id} role="checkbox" aria-checked={on} onclick={() => toggle(s.id)}>
          <Icon name={s.icon} />
          <span class="words">
            <span>{s.id === "subsonic" ? "Navidrome" : s.name}</span>
            <span class="sub">{s.id === "subsonic" ? W.welcomeServerAbout : s.about}</span>
          </span>
          <span class="mark" class:on>{#if on}<Icon name="check" />{/if}</span>
        </button>
      {/each}
    </div>
  </div>
  <div class="end">
    <button class="text-action" id="welcome-pair" onclick={pair}>{W.syncPair}</button>
    <button class="pill" id="welcome-continue" disabled={!picked.length} onclick={next}>{W.continueOn}</button>
  </div>
</div>

<style>
  .welcome {
    height: 100dvh;
    display: flex;
    flex-direction: column;
  }
  .body,
  .end {
    width: 100%;
    max-width: 560px;
    margin: 0 auto;
    padding: 0 var(--gutter);
  }
  .body {
    flex: 1;
    overflow-y: auto;
    padding-top: clamp(20px, 7dvh, 56px);
  }
  h1 {
    font-size: 38px;
    line-height: 44px;
    text-wrap: balance;
  }
  @media (max-width: 599px) {
    h1 {
      font-size: clamp(30px, 10vw, 38px);
      line-height: 1.12;
    }
    h1.balanced {
      max-width: 8em;
    }
  }
  /* A source's pick: an empty ring, or picked, a disc in the accent with a check. */
  .mark {
    flex: none;
    display: grid;
    place-items: center;
    width: 22px;
    height: 22px;
    border-radius: 50%;
    box-shadow: inset 0 0 0 1.5px color-mix(in srgb, var(--ink) 30%, transparent);
  }
  .mark.on {
    background: var(--accent);
    box-shadow: none;
    color: var(--on-accent);
  }
  .mark :global(.icon) {
    width: 14px;
    height: 14px;
    margin: 0;
  }
  .end {
    flex: none;
    text-align: center;
    padding-top: 8px;
    padding-bottom: calc(16px + env(safe-area-inset-bottom));
  }
  .end .pill {
    margin-top: 8px;
    width: 100%;
  }
</style>
