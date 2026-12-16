// Reactive UI language state for the web client.
// English is built in (zero extra bytes); other locales lazy-load their compact JSON bundle on demand.

import { ask } from "../rpc";

export type LocaleBundle = {
  s: Record<string, string>;
  p: Record<string, Record<string, string>>;
  a?: Record<string, string[]>;
};

const loaders: Record<string, () => Promise<{ default: LocaleBundle }>> = {
  es: () => import("../i18n/es.json") as Promise<{ default: LocaleBundle }>,
  pl: () => import("../i18n/pl.json") as Promise<{ default: LocaleBundle }>,
  "zh-Hans": () => import("../i18n/zh-Hans.json") as Promise<{ default: LocaleBundle }>,
  "zh-Hant": () => import("../i18n/zh-Hant.json") as Promise<{ default: LocaleBundle }>,
};

/** The core's answer for the language spoken (crates/web `language`). */
type Spoken = { tag: string; plurals: string[] };

class I18n {
  lang = $state("en");
  dict = $state.raw<Record<string, string>>({});
  plurals = $state.raw<Record<string, Record<string, string>>>({});
  arrays = $state.raw<Record<string, string[]>>({});
  /** The plural category of each count up to twice the cycle (the core's `plural_table`). */
  categories = $state.raw<string[]>([]);
  private seq = 0;

  async apply({ tag, plurals }: Spoken): Promise<void> {
    const ticket = ++this.seq;
    if (typeof document !== "undefined") document.documentElement.lang = tag;
    const loader = loaders[tag];
    if (!loader) {
      this.lang = "en";
      this.dict = {};
      this.plurals = {};
      this.arrays = {};
      this.categories = plurals;
      return;
    }
    try {
      const mod = await loader();
      if (ticket !== this.seq) return;
      const b = mod.default;
      this.lang = tag;
      this.dict = b.s ?? {};
      this.plurals = b.p ?? {};
      this.arrays = b.a ?? {};
      this.categories = plurals;
    } catch {
      if (ticket === this.seq) this.lang = "en";
    }
  }

  /** The plural category of count `n`, as the core's table gives it: past the table, a count takes the
   * category of its place in the table's second cycle. */
  category(n: number): string {
    const table = this.categories;
    const cycle = table.length / 2;
    const at = Math.abs(Math.trunc(n));
    return (at < table.length ? table[at] : table[cycle + (at % cycle)]) ?? "other";
  }
}

export const i18n = new I18n();

/** Asks the core which language to speak (the setting, resolved against the browser's) and loads it. */
export async function refreshLanguage(): Promise<void> {
  try {
    await i18n.apply(JSON.parse(await ask<string>("language", navigator.language ?? "")));
  } catch {
    // The worker did not answer: the page stays in the language it speaks.
  }
}

/** Translates a canonical English string into the active locale (reactive in Svelte components). */
export function t(en: string): string {
  return i18n.dict[en] ?? en;
}

/** Translates a formatted string with `%1$s` / `%1$d` / `%1$+d` (its argument signed already) / `%s` / `%d`
 * placeholders. */
export function tf(en: string, ...args: (string | number)[]): string {
  let out = t(en);
  args.forEach((arg, idx) => {
    const s = String(arg);
    out = out.replaceAll(`%${idx + 1}$s`, s).replaceAll(`%${idx + 1}$d`, s).replaceAll(`%${idx + 1}$+d`, s);
  });
  for (const arg of args) {
    const s = String(arg);
    if (out.includes("%s")) out = out.replace("%s", s);
    else if (out.includes("%d")) out = out.replace("%d", s);
  }
  return out;
}

/** Translates a CLDR pluralized string by key and integer count. */
export function tp(key: string, n: number, fallbackOne: string, fallbackOther: string): string {
  const forms = i18n.plurals[key];
  let tmpl: string;
  const cat = i18n.category(n);
  const fallback = cat === "one" ? fallbackOne : fallbackOther;
  if (forms) {
    tmpl = forms[cat] ?? forms.other ?? forms.many ?? forms.one ?? fallback;
  } else {
    tmpl = fallback;
  }
  if (tmpl.includes("%s")) return tmpl.replaceAll("%s", n.toLocaleString(i18n.lang));
  return tmpl.replaceAll("%1$d", String(n)).replaceAll("%d", String(n)).replaceAll("{n}", String(n));
}

/** Returns a translated string array (for example weekdays), or the English fallback. */
export function ta(key: string, fallback: string[]): string[] {
  const arr = i18n.arrays[key];
  return arr && arr.length === fallback.length ? arr : fallback;
}

/** Wraps a nested word table so every static string leaf reacts live to language changes. */
export function localized<T extends Record<string, unknown>>(raw: T): T {
  const cache = new WeakMap<object, unknown>();
  const wrap = (obj: object): unknown => {
    const hit = cache.get(obj);
    if (hit) return hit;
    const proxy = new Proxy(obj, {
      get(target, prop, receiver) {
        const val = Reflect.get(target, prop, receiver);
        if (typeof val === "string") return t(val);
        if (val && typeof val === "object" && !Array.isArray(val)) return wrap(val);
        return val;
      },
    });
    cache.set(obj, proxy);
    return proxy;
  };
  return wrap(raw) as T;
}
