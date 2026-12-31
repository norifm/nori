import { same } from "../records";
import { W } from "../words";
import { bound, library, reading } from "./library.svelte";
import { ui } from "./ui.svelte";

/** One page of a long list, and where the page after it starts; null when it was the last. */
export type ListPage<T, Next> = { rows: T[]; next: Next | null };

/** A list read a page at a time as its end nears (`readOn`, asked by ReadOn.svelte), so a library of any size
 * opens as fast as a small one. `asks` is what it asks for, a plain value of the page's state: another reads
 * the list anew, the rows before kept until the answer comes. `page` reads the page of it that starts at
 * `from`, the first without one. Read again for the same (a heart, a visit), the list comes back as long as it
 * was, so nothing moves under who is reading far down it. Called while a component starts. */
export function paged<Ask, T, Next>(top: string, asks: () => Ask, page: (ask: Ask, from?: Next) => Promise<ListPage<T, Next>>) {
  const name = (ask: Ask) => ({ opened: library.opened, ask });
  type Read = ListPage<T, Next> & { ask: Ask; of: ReturnType<typeof name> };
  /** The rows listed now, and for what: not state, or reading on would read the list anew. */
  let listed: Pick<Read, "of"> & { rows: number } | undefined;
  const first = reading(top, () => top, async (): Promise<Read> => {
    const ask = asks();
    const of = name(ask);
    let { rows, next } = await page(ask);
    while (next !== null && listed && rows.length < listed.rows && same(listed.of, of)) {
      const more = await page(ask, next);
      [rows, next] = [rows.concat(more.rows), more.next];
    }
    return { ask, of, rows, next };
  });
  /** The list as read on from `of`. */
  let on = $state.raw<{ of?: Read; read?: Read }>({});
  const read = $derived(on.read && on.of === first.data ? on.read : first.data);
  $effect(() => {
    listed = read && { of: read.of, rows: read.rows.length };
  });
  /** The list the page on its way goes on from. */
  let asking: Read | undefined;

  return {
    get rows(): T[] | undefined {
      return read?.rows;
    },
    get error() {
      return first.error;
    },
    again: first.again,
    /** Whether pages follow. */
    get more() {
      return (read?.next ?? null) !== null;
    },
    /** What is listed answers what is asked now, not what was before. */
    get answered() {
      return same(read?.of, name(asks()));
    },
    /** Adds the page after those listed, dropped when the list was read anew meanwhile. One that fails is
     * said, and the list nearing its end again asks again. */
    async readOn() {
      const [of, at] = [first.data, read];
      if (!at || at.next === null || asking === at) return;
      const from = at.next;
      asking = at;
      try {
        const got = await bound(() => page(at.ask, from));
        if (got && first.data === of) on = { of, read: { ...at, rows: at.rows.concat(got.value.rows), next: got.value.next } };
      } catch (e) {
        if (first.data === of) ui.say(W.pageFailed(e));
      } finally {
        if (asking === at) asking = undefined;
      }
    },
  };
}
