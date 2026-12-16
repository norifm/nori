// A page about one cover lends the page and the chrome its colors (`ui.tint`) while it is open, the
// season's until they come, and gets the cover's look (its wash) to draw. Called while a component is made.
import { ask } from "../rpc";
import { coverLook, type CoverLook } from "./coverLook";
import { looks } from "./theme.svelte";
import { ui } from "./ui.svelte";

/** Lends the colors of the cover at `cover()` while the calling component lives; its look, once read. The
 * page of one record (`item()`, its id) keeps the colors of the first cover it had, as the core picks them
 * (`page_tint`). */
export function lendCover(cover: () => string | undefined, item: () => string | undefined = () => undefined, portrait?: () => { src: string; wide: boolean } | undefined): { readonly look: CoverLook | null } {
  const me = {};
  let look = $state.raw<CoverLook | null>(null);
  // The tint kept, and the cover and appearance whose look is worn. Asked in turn, so each answer builds on the last.
  let tint: { item: string | null; cover: string | null } = { item: null, cover: null };
  let worn: { cover: string; rev: number; photo?: string; wide?: boolean } | null = null;
  let asked: Promise<unknown> = Promise.resolve();
  $effect(() => {
    const rev = looks.rev;
    const photo = portrait?.();
    const offered = cover() ?? photo?.src ?? null;
    const of = item() ?? null;
    let gone = false;
    asked = asked
      .then(() => ask<string | null>("page_tint", tint.item, tint.cover, of, offered))
      .then((src) => {
        tint = { item: of, cover: src };
        if (gone || (src && worn?.cover === src && worn.rev === rev && worn.photo === photo?.src && worn.wide === photo?.wide)) return;
        if (!src) {
          ui.tint = null;
          look = null;
          worn = null;
          return;
        }
        void coverLook(src, photo?.src, photo?.wide).then((l) => {
          if (gone) return;
          ui.tint = l ? { by: me, vars: l.vars } : null;
          look = l;
          worn = { cover: src, rev, photo: photo?.src, wide: photo?.wide };
        });
      })
      .catch(() => {});
    return () => {
      gone = true;
    };
  });
  $effect(() => () => {
    if (ui.tint?.by === me) ui.tint = null;
  });
  return {
    get look() {
      return look;
    },
  };
}
