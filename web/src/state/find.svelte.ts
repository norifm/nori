import { pack, unpack } from "../records";
import { ask, latest } from "../rpc";

let nextIndex = 0;

/** Call inside the effect that owns the list. Its nested effect tracks only the query.
 * A fresh id keeps a late response for an old list from replacing the new index. */
export function filterIndex(fields: string[][]) {
  const id = ++nextIndex;
  const rows = pack(fields);
  let sent = false;
  let closed = false;
  $effect(() => () => {
    closed = true;
    if (sent) void ask("filter_drop", id).catch(() => {});
  });
  return async (query: string): Promise<number[]> => {
    const upload = sent ? undefined : rows;
    sent = true;
    let reply = await ask("filter_rows", id, upload, query);
    // The worker may have changed, or evicted this list.
    if (!reply && !closed) reply = await ask("filter_rows", id, rows, query);
    return reply ? unpack(reply) : [];
  };
}

/** What `all()` keeps of its rows while `find()` narrows them by their `words`. */
export function found<T>(all: () => T[], words: (row: T) => string[], find: () => string) {
  const every = $derived(all());
  const filtering = $derived(!!find().trim());
  let kept = $state.raw<{ of: T[]; indices?: number[] }>({ of: [] });
  $effect(() => {
    const of = every;
    if (!filtering) return void (kept = { of });
    const search = filterIndex(of.map(words));
    $effect(() => latest(search(find()), (indices) => (kept = { of, indices })));
  });
  const rows = $derived(kept.indices?.map((i) => kept.of[i]) ?? kept.of);
  return {
    get rows() { return rows; },
    // Never use positions from an earlier order to edit or play the new list.
    get indices() { return kept.of === every ? kept.indices : undefined; },
  };
}
