import { ask, unlessElsewhere } from "../rpc";
import { ui } from "./ui.svelte";

// Covers that could not be loaded are tried again once the browser is back online.
export const covers = $state({ tries: 0 });
addEventListener("online", () => covers.tries++);

/** The address of the cover that could not be loaded. The browser asks for covers itself, so while a profile
 * is signed out the core hears of it here: the server counts it as one more refused login. */
export function coverMissed(e: Event): string {
  const at = (e.currentTarget as HTMLImageElement).getAttribute("src") ?? "";
  if (ui.signedOut.length) void ask("cover_refused", at).catch(unlessElsewhere);
  return at;
}
