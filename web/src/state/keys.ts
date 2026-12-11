// Keys for keyed `{#each}` blocks that never repeat. Svelte throws, in a production build too, when two
// items of one block share a key, and the page stops updating; ours come from the server's ids, and a
// server may list one album or artist twice (#264). A key seen again gets its count among its repeats
// appended ("id", "id\u001e2", ...), as Android's lists do (UniqueKeys.kt).

/** `raw` with each repeat made unique by its count. */
export function uniqueKeys(raw: readonly unknown[]): unknown[] {
  const seen = new Map<unknown, number>();
  return raw.map((k) => {
    const n = (seen.get(k) ?? 0) + 1;
    seen.set(k, n);
    return n === 1 ? k : `${String(k)}\u001e${n}`;
  });
}

const kept = new WeakMap<readonly unknown[], { raw: unknown[]; keys: unknown[] }>();

/**
 * The key of `list`'s item `i`, `key` of it made unique within the list: `{#each list as x, i (keyAt(list,
 * i, (x) => x.id))}`. The list's keys are worked out once and again whenever an item's own key is not the
 * one they were worked out from (a list changed in place).
 */
export function keyAt<T>(list: readonly T[], i: number, key: (item: T) => unknown): unknown {
  const own = key(list[i]);
  let k = kept.get(list);
  if (!k || k.raw.length !== list.length || k.raw[i] !== own) {
    const raw = list.map(key);
    k = { raw, keys: uniqueKeys(raw) };
    kept.set(list, k);
  }
  return k.keys[i];
}
