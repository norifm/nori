// One plugin on its own thread. A plugin's host calls block, so its HTTP is synchronous XHR, which only a
// worker may do. It says what changed to the page, which keeps it (`host.svelte.ts`).

import type { Code, Row, Value } from "./types";
import { valueOf, witValue } from "./types";
import { wasi } from "./wasi";

/** Where a plugin's overrides are kept in its store, as native hosts keep them; each value as text. */
const OVERRIDE = "nori/override/";

/** A previous version may have saved keys the installed package no longer declares. */
export function overridesIn(data: Map<string, Uint8Array>, declared: string[]): [string, string][] {
  const overrides: [string, string][] = [];
  if (!declared.length) return overrides;
  for (const [name, value] of data) {
    if (!name.startsWith(OVERRIDE)) continue;
    const key = name.slice(OVERRIDE.length);
    if (declared.includes(key)) overrides.push([key, new TextDecoder().decode(value)]);
  }
  return overrides;
}

/** The first message: the plugin to run. `proxy`: the address that carries its requests, if the page's
 * server has one. */
/** `servers`: the open profile's addresses, which `server` among its hosts reaches; `anyHost`: the user let
 * it reach any public host (`*` among them). */
export type Start = { code: Code; net: string[]; servers: string[]; anyHost: boolean; overrides: string[]; proxy: string | null; rows: Row[]; values: Record<string, Value>; data: Map<string, Uint8Array> };
/** A call on one of its exports: `at` the interface, `call` the function. */
export type Call = { n: number; at: "lifecycle" | "hooks" | "slots"; call: string; args: unknown[] };

/** A row's value as set since it started. */
export type RowSet = { row: string; value: Value };

type Header = { name: string; value: string };
type HttpRequest = { method: string; url: string; headers: Header[]; body?: Uint8Array; timeoutMs?: number };
type HttpResponse = { status: number; headers: Header[]; body: Uint8Array };
type Answer = { ok: HttpResponse } | { failed: { kind: string; detail: string } };

const scope = self as unknown as { postMessage(m: unknown): void; onmessage: ((e: MessageEvent) => void) | null };
const decline = (kind: string, detail: string) => ({ payload: { kind, detail } });

/** Whether a host is among those the manifest names (`*.` a domain and what's under it), one of the
 * profile's servers with `server`, or with `*` and the user's leave any but an address of this network. */
function reaches(start: Start, host: string) {
  const named = start.net.some((d) => (d.startsWith("*.") ? host === d.slice(2) || host.endsWith(d.slice(1)) : host === d));
  const server = start.net.includes("server") && start.servers.some((u) => URL.canParse(u) && new URL(u).hostname.toLowerCase() === host);
  return named || server || (start.net.includes("*") && start.anyHost && !local(host));
}

/** A name or IP of this device or its network, which a browser can tell without a lookup. */
function local(host: string) {
  const v4 = host.match(/^(\d+)\.(\d+)\.\d+\.\d+$/)?.slice(1).map(Number);
  if (v4) return v4[0] === 10 || v4[0] === 127 || (v4[0] === 172 && v4[1] >= 16 && v4[1] < 32) || (v4[0] === 192 && v4[1] === 168) || (v4[0] === 169 && v4[1] === 254);
  return host === "localhost" || host.endsWith(".local") || host.startsWith("[");
}

function perform(start: Start, r: HttpRequest): HttpResponse {
  let host: string;
  try {
    host = new URL(r.url).hostname.toLowerCase();
  } catch {
    throw decline("refused", `not a URL: ${r.url}`);
  }
  if (!reaches(start, host)) throw decline("refused", `${host} is not among its hosts`);
  const x = new XMLHttpRequest();
  const method = r.method.toUpperCase();
  x.open(method, start.proxy ? `${start.proxy}?to=${encodeURIComponent(r.url)}` : r.url, false);
  x.responseType = "arraybuffer";
  x.timeout = r.timeoutMs ?? 30_000;
  if (start.proxy) x.setRequestHeader("X-Plugin-Headers", JSON.stringify(r.headers.map((h) => [h.name, h.value])));
  else for (const h of r.headers) x.setRequestHeader(h.name, h.value);
  try {
    x.send(r.body as XMLHttpRequestBodyInit | undefined);
  } catch (e) {
    throw decline((e as Error).name === "TimeoutError" ? "timeout" : "network", String(e));
  }
  const headers = x
    .getAllResponseHeaders()
    .trim()
    .split(/\r?\n/)
    .filter(Boolean)
    .map((l) => {
      const at = l.indexOf(":");
      return { name: l.slice(0, at), value: l.slice(at + 1).trim() };
    });
  return { status: x.status, headers, body: new Uint8Array(x.response as ArrayBuffer) };
}

/** The plugin API's imports, over what it was started with. */
function imports(start: Start) {
  const { data, rows, values, overrides } = start;
  const told = (m: unknown) => scope.postMessage(m);
  const set = (key: string, value: Uint8Array) => {
    data.set(key, value);
    told({ set: key, value });
  };
  const unset = (key: string) => {
    data.delete(key);
    told({ unset: key });
  };
  const answers = new Map<bigint, Answer>();
  let nextRequest = 1n;
  const timers = new Map<number, ReturnType<typeof setTimeout>>();
  const CACHE = "cache\0";
  return {
    ...wasi((words) => told({ log: words })),
    "nori:plugin/log": { write: (level: string, line: string) => told({ log: `${level}: ${line}` }) },
    "nori:plugin/store": { get: (k: string) => data.get(k), set, remove: unset, keys: (prefix: string) => [...data.keys()].filter((k) => k.startsWith(prefix) && !k.startsWith(CACHE)) },
    "nori:plugin/cache": { get: (k: string) => data.get(CACHE + k), put: (k: string, v: Uint8Array) => set(CACHE + k, v), remove: (k: string) => unset(CACHE + k), path: () => undefined },
    "nori:plugin/http": {
      fetch: (r: HttpRequest) => perform(start, r),
      // Done by the time `start` returns: a worker has one thread and this XHR blocks it.
      start: (r: HttpRequest) => {
        const id = nextRequest++;
        try {
          answers.set(id, { ok: perform(start, r) });
        } catch (e) {
          answers.set(id, { failed: (e as { payload: { kind: string; detail: string } }).payload });
        }
        return id;
      },
      wait: (ids: BigUint64Array) => ids[0],
      take: (id: bigint) => {
        const a = answers.get(id);
        answers.delete(id);
        if (!a) return undefined;
        return "ok" in a ? { tag: "ok", val: a.ok } : { tag: "err", val: a.failed };
      },
    },
    "nori:plugin/notices": { show: (tone: string, words: string, args: string[]) => told({ notice: { tone, words, args } }) },
    "nori:plugin/rows": {
      get: (id: string) => {
        const row = rows.find((r) => r.id === id);
        const v = row && valueOf(row, values);
        return row && v !== undefined ? witValue(row, v) : undefined;
      },
      set: (shown: [string, { val: unknown }][]) => told({ now: shown.map(([row, v]) => [row, Number(v.val)]) }),
      setStatus: (row: string, words: string, args: string[]) => told({ status: { row, words, args } }),
      setShown: (row: string, shown: boolean, enabled: boolean) => told({ shown: { row, shown, enabled } }),
    },
    // The core can't be asked from here while a plugin waits, so a plugin reading a setting hears none.
    "nori:plugin/settings": {
      stored: () => undefined,
      effective: () => undefined,
      override: (changes: [string, { val: unknown }][]) => {
        const refused = changes.find(([k]) => !overrides.includes(k));
        if (refused) throw decline("refused", `${refused[0]} is not among its overrides`);
        for (const [k, v] of changes) set(OVERRIDE + k, new TextEncoder().encode(String(v.val)));
        told({ overrides: overridesIn(data, overrides) });
      },
      clear: (keys: string[]) => {
        for (const k of keys.length > 0 ? keys : overrides) unset(OVERRIDE + k);
        told({ overrides: overridesIn(data, overrides) });
      },
    },
    "nori:plugin/timers": {
      start: (id: number, ms: number, repeat: boolean) => {
        clearTimeout(timers.get(id));
        // As the other clients: a repeating timer fires every 20 ms at most.
        if (repeat) ms = Math.max(ms, 20);
        const fire = () => {
          if (repeat) timers.set(id, setTimeout(fire, ms));
          exportsOf?.hooks.on({ tag: "timer", val: id });
        };
        timers.set(id, setTimeout(fire, ms));
      },
      stop: (id: number) => clearTimeout(timers.get(id)),
    },
  };
}

type Exports = Record<"lifecycle" | "hooks" | "slots", Record<string, (...args: unknown[]) => unknown>>;
let exportsOf: Exports | undefined;

async function run(start: Start) {
  const url = URL.createObjectURL(new Blob([start.code.js], { type: "text/javascript" }));
  const glue = await import(/* @vite-ignore */ url);
  URL.revokeObjectURL(url);
  const modules = new Map(await Promise.all(Object.entries(start.code.cores).map(async ([name, bytes]) => [name, await WebAssembly.compile(bytes as BufferSource)] as const)));
  exportsOf = await glue.instantiate((name: string) => modules.get(name), imports(start), WebAssembly.instantiate);
}

let ready: Promise<void> | undefined;
let values: Record<string, Value>;

scope.onmessage = async (e: MessageEvent) => {
  if (!ready) {
    values = (e.data as Start).values;
    ready = run(e.data as Start);
    ready.then(
      () => scope.postMessage({ started: true }),
      (err) => scope.postMessage({ failed: String(err) }),
    );
    return;
  }
  await ready;
  if ("row" in e.data) {
    const { row, value } = e.data as RowSet;
    values[row] = value;
    return;
  }
  const { n, at, call, args } = e.data as Call;
  try {
    scope.postMessage({ n, value: exportsOf![at][call](...args) });
  } catch (err) {
    scope.postMessage({ n, error: String(err) });
  }
};
