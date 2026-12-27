import { ask } from "../rpc";

// Covers that could not be loaded are tried again once the browser is back online, or the server that refused
// them takes the login again.
export const covers = $state({ tries: 0 });
addEventListener("online", () => covers.tries++);

let due = false;
/** A page's covers are worth loading again together: once for all of them. */
function again() {
  if (due) return;
  due = true;
  setTimeout(() => {
    due = false;
    covers.tries++;
  }, 100);
}

/** The address of the cover that could not be loaded. The browser asks for covers itself, so the core hears of
 * it here: it says when one refused for the login is worth loading again. */
export function coverMissed(e: Event): string {
  const at = (e.currentTarget as HTMLImageElement).getAttribute("src") ?? "";
  void ask<boolean>("cover_failed", at)
    .then((worth) => worth && again())
    .catch(() => {});
  return at;
}
