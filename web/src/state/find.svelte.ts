import { ask } from "../rpc";

let nextIndex = 0;

/** Call inside the effect that owns the list. Its nested effect tracks only the query.
 * A fresh id keeps a late response for an old list from replacing the new index. */
export function filterIndex(fields: string[][]) {
  const id = ++nextIndex;
  const rows = JSON.stringify(fields);
  let sent = false;
  let closed = false;
  $effect(() => () => {
    closed = true;
    if (sent) void ask("filter_drop", id).catch(() => {});
  });
  return async (query: string): Promise<number[]> => {
    const upload = sent ? undefined : rows;
    sent = true;
    let reply = await ask<string | undefined>("filter_rows", id, upload, query);
    // The worker may have changed, or evicted this list.
    if (reply == null && !closed) reply = await ask<string>("filter_rows", id, rows, query);
    return reply == null ? [] : JSON.parse(reply);
  };
}

/** What `all()` keeps of its rows while `find()` narrows them by their `words`. */
export function found<T>(all: () => T[], words: (row: T) => string[], find: () => string): { readonly rows: T[] } {
  let rows = $state.raw<T[]>([]);
  const active = $derived(!!find().trim());
  $effect(() => {
    const every = all();
    if (!active) return void (rows = every);
    const search = filterIndex(every.map(words));
    $effect(() => {
      let gone = false;
      void search(find()).then((matches) => !gone && (rows = matches.map((i) => every[i])));
      return () => { gone = true; };
    });
  });
  return {
    get rows() {
      return rows;
    },
  };
}
