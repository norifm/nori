import { ask, unlessElsewhere } from "../rpc";
import { player } from "./player.svelte";

/** The page a queue is started from, as the core names it (`PageOrigin`): `kind` its `OriginKind`. */
export type PlayedPage = { kind: string; id: string; source?: string | null };

const START = { pausing: false, toggles: false };

/** The Play of `page` as it stands (the core's `hero_buttons`): Pause while the queue the page started sounds.
 * `press` pauses or resumes that queue, else does `start`. Without a page it only starts. Called while a
 * component starts. */
export function pagePlay(page: () => PlayedPage | undefined) {
  let now = $state.raw(START);
  $effect(() => {
    // Asked again as the player shows something else.
    void player.now;
    const p = page();
    if (!p || !player.up) return void (now = START);
    let gone = false;
    ask<string>("page_play", p.kind, p.id, p.source ?? undefined).then((b) => !gone && (now = JSON.parse(b)), unlessElsewhere);
    return () => {
      gone = true;
    };
  });
  return {
    get pausing() {
      return now.pausing;
    },
    get toggles() {
      return now.toggles;
    },
    press(start: () => void) {
      if (now.toggles) void player.control("toggle");
      else start();
    },
  };
}
