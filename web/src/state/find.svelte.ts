import { ask } from "../rpc";

/** What `all()` keeps of its rows while `find()` narrows them by their `words` (the core's `filter_rows`); all of them while it is blank. */
export function found<T>(all: () => T[], words: (row: T) => string[], find: () => string): { readonly rows: T[] } {
  let rows = $state.raw<T[]>([]);
  $effect(() => {
    const every = all();
    const f = find();
    if (!f.trim()) return void (rows = every);
    let gone = false;
    void ask<string>("filter_rows", JSON.stringify(every.map(words)), f).then((r) => !gone && (rows = (JSON.parse(r) as number[]).map((i) => every[i])));
    return () => {
      gone = true;
    };
  });
  return {
    get rows() {
      return rows;
    },
  };
}
