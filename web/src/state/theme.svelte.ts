// The page's colors: the core's season palette (the `season` and appearance settings, the date and the
// browser's zone) written into CSS custom properties on :root. Worked out again on load, when the page
// becomes visible again, when the system's color scheme changes and when a setting changes; never on a timer.
import { unpack, same } from "../records";
import { publicApp } from "./hostConfig.svelte";
import { ask } from "../rpc";

/** What the core hands over (`Nori::theme`): `#rrggbb` colors. */
type Colors = { season: string; dark: boolean; page: string; surface: string; ink: string; ink2: string; idle: string; hair: string; outline: string; accent: string; on: string; onAccent: string; still?: boolean; playlistNotes: boolean; tiles?: Tile[]; usage?: string[] };
/** A season's tile: its paper and accent in the appearance worn. */
export type Tile = { season: string; page: string; accent: string };

const KEY = "nori-theme";
const VARS: [keyof Colors, string][] = [
  ["page", "--page"],
  ["surface", "--surface"],
  ["ink", "--ink"],
  ["ink2", "--ink2"],
  ["idle", "--idle"],
  ["hair", "--hair"],
  ["outline", "--outline"],
  ["accent", "--accent"],
  ["on", "--on"],
  ["onAccent", "--on-accent"],
];

/** How long the page takes to change to new colors (a season, an appearance, a cover's), ms: everything
 * dyed on the paper changes over the same time, from the same frame. */
export const RECOLOR_MS = 340;

/** The calendar's season now (SPRING ... WINTER), the seasons' tiles,
 * as the core last said, and its colors as CSS custom properties, for what wears them itself. */
export const worn = $state({ season: "AUTUMN", playlistNotes: true, tiles: [] as Tile[], usage: [] as string[], vars: "" });

/** What the core works a theme out from: the browser's date and zone, and its color scheme. */
export function today(): [number, number, string, boolean] {
  const now = new Date();
  return [now.getMonth() + 1, now.getDate(), Intl.DateTimeFormat().resolvedOptions().timeZone, matchMedia("(prefers-color-scheme: dark)").matches];
}

function apply(c: Colors) {
  Object.assign(worn, { season: c.season }, c.tiles ? { tiles: c.tiles } : {}, c.usage ? { usage: c.usage } : {});
  const root = document.documentElement;
  for (const [k, v] of VARS) root.style.setProperty(v, c[k] as string);
  worn.vars = VARS.map(([k, v]) => `${v}:${c[k]}`).join(";");
  root.classList.toggle("dark", c.dark);
  root.style.colorScheme = c.dark ? "dark" : "light";
  // nori's Motion setting, as on every client: animations run unless it asks for less.
  root.classList.toggle("still", !!c.still);
  let meta = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
  if (!meta) {
    meta = document.createElement("meta");
    meta.name = "theme-color";
    document.head.append(meta);
  }
  meta.content = c.page;
}

/** The colors worn last, so the first paint is not a flash of the system's. */
function remembered() {
  try {
    const saved = localStorage.getItem(KEY);
    if (!saved) return;
    // The first paint runs before the database opens. Upgrade the previous theme at the next refresh.
    const c = saved.startsWith("{") ? JSON.parse(saved) as Colors : unpack<Colors>(Uint8Array.from(atob(saved), (ch) => ch.charCodeAt(0)));
    if (c) apply({ ...c, idle: c.idle ?? c.ink2 });
  } catch {
    /* no storage: the core's answer comes in a moment */
  }
}

/** Asks the core for the colors and wears them; later changes fade in (the `themed` class turns the transition on). */
export async function refreshTheme() {
  const said = await ask("theme", ...today());
  const c = unpack(said) as Colors;
  // A plugin can disable notes while a playlist card is retained. Only trust the live setting.
  worn.playlistNotes = c.playlistNotes;
  apply(c);
  looks.day = today().slice(0, 3).join(" ");
  if (same(c, last)) return;
  looks.rev++;
  last = c;
  // After the first colors are in, so they do not fade in from the system's.
  requestAnimationFrame(() => document.documentElement.classList.add("themed"));
  try {
    localStorage.setItem(KEY, btoa(String.fromCharCode(...said)));
  } catch {
    /* private window */
  }
}

/** `rev` is bumped when the theme changes: a cover's look is worked out again on the new paper. `day`: the date
 * and zone here, for what is a day's (the mixes). */
export const looks = $state({ rev: 0, day: "" });
/** The colors as last said. */
let last: Colors | undefined;

/** Wears the colors from last time and keeps them current once the core is up (`refreshTheme`). */
export function startTheme() {
  document.documentElement.style.setProperty("--recolor", `${RECOLOR_MS}ms`);
  if (publicApp) document.documentElement.style.colorScheme = "dark";
  remembered();
  document.addEventListener("visibilitychange", () => !document.hidden && void refreshTheme().catch(() => {}));
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => void refreshTheme().catch(() => {}));
}
