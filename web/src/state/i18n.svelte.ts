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
};

function resolveTag(setting: string): string {
  const up = setting.toUpperCase();
  if (up === "ENGLISH" || up === "EN") return "en";
  if (up === "SPANISH" || up === "ES") return "es";
  if (up === "POLISH" || up === "PL") return "pl";
  const nav = (typeof navigator !== "undefined" ? navigator.language : "") || "";
  const primary = nav.split(/[-_]/)[0]?.toLowerCase();
  return primary && primary in loaders ? primary : "en";
}

function pluralCategory(lang: string, n: number): "one" | "few" | "many" | "other" {
  const abs = Math.abs(Math.trunc(n));
  if (lang === "pl") {
    const mod10 = abs % 10;
    const mod100 = abs % 100;
    if (abs === 1) return "one";
    if (mod10 >= 2 && mod10 <= 4 && !(mod100 >= 12 && mod100 <= 14)) return "few";
    return "many";
  }
  return abs === 1 ? "one" : "other";
}

class I18n {
  lang = $state("en");
  dict = $state.raw<Record<string, string>>({});
  plurals = $state.raw<Record<string, Record<string, string>>>({});
  arrays = $state.raw<Record<string, string[]>>({});
  private seq = 0;

  async apply(setting: string): Promise<void> {
    const resolved = resolveTag(setting);
    const ticket = ++this.seq;
    if (typeof document !== "undefined") document.documentElement.lang = resolved;
    if (resolved === "en") {
      this.lang = "en";
      this.dict = {};
      this.plurals = {};
      this.arrays = {};
      return;
    }
    const loader = loaders[resolved];
    if (!loader) return;
    try {
      const mod = await loader();
      if (ticket !== this.seq) return;
      const b = mod.default;
      this.lang = resolved;
      this.dict = b.s ?? {};
      this.plurals = b.p ?? {};
      this.arrays = b.a ?? {};
    } catch {
      if (ticket === this.seq) this.lang = "en";
    }
  }
}

export const i18n = new I18n();

/** Reads the saved language setting from the worker and loads its bundle if needed. */
export async function refreshLanguage(): Promise<void> {
  try {
    const v = JSON.parse(await ask<string>("settings", "language")) as { language?: string };
    await i18n.apply(v.language ?? "SYSTEM");
  } catch {
    await i18n.apply("SYSTEM");
  }
}

/** Translates a canonical English string into the active locale (reactive in Svelte components). */
export function t(en: string): string {
  return i18n.dict[en] ?? en;
}

/** Translates a formatted string with `%1$s` / `%s` / `%d` placeholders. */
export function tf(en: string, ...args: (string | number)[]): string {
  let out = t(en);
  args.forEach((arg, idx) => {
    const s = String(arg);
    out = out.replaceAll(`%${idx + 1}$s`, s).replaceAll(`%${idx + 1}$d`, s);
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
  if (forms) {
    const cat = pluralCategory(i18n.lang, n);
    tmpl = forms[cat] ?? forms.other ?? forms.many ?? forms.one ?? (n === 1 ? fallbackOne : fallbackOther);
  } else {
    tmpl = n === 1 ? fallbackOne : fallbackOther;
  }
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
