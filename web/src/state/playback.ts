import { same, unpack } from "../records.ts";
import type { Now, QueueSong } from "./types";

/** What changed in the rows the page holds: how many of them stay at the start and at the end, the rows
 * between, and every row's place in the list; or, when only their order did, where each stood among them. */
type Change = { start: number; end: number; rows: QueueSong[]; order: number[] } | { places: number[] };
type Report = Omit<Now, "queue"> & { queue: QueueSong[] | Change | null };

/** The rows after `change` to those `held`; a row that stays is the same object unless its place moved. */
function changed(held: QueueSong[], change: Change) {
  if ("places" in change) return change.places.map((at) => held[at]);
  const { start, end, rows, order } = change;
  const all = [...held.slice(0, start), ...rows, ...held.slice(held.length - end)];
  return all.map((row, at) => (row.index === order[at] ? row : { ...row, index: order[at] }));
}

/** `read` with one call under way at a time. Those made meanwhile share the one after it, which sees all that
 * changed before they were made: a page still reading the queue would be sent all of it again for each. */
export function oneAtATime(read: () => Promise<void>): () => Promise<void> {
  let under: Promise<void> | undefined;
  let next: Promise<void> | undefined;
  const start = () => (under = read().finally(() => (under = undefined)));
  const again = () => {
    next = undefined;
    return start();
  };
  return () => {
    // Between the two, the next one is still to start.
    if (next) return next;
    if (!under) return start();
    // Whether the one under way failed is for those who asked for it.
    return (next = under.then(again, again));
  };
}

/** What the page draws from the worker's playback reports. */
export class PlaybackReads {
  private asked = 0;
  private accepted = 0;
  private redraw = 0;
  private status?: Omit<Now, "queue"> & { queue: number };
  private queue?: { request: number; revision: number; rows: QueueSong[] };

  /** A change to the library or its seals can change a row without moving the queue. */
  async read(revision: number, ask: (request: number, held?: number) => Promise<{ value: Uint8Array } | null>) {
    const request = ++this.asked;
    const held = this.queue?.revision === revision ? this.queue : undefined;
    const got = await ask(request, held?.request);
    if (!got || request < this.accepted) return;
    this.accepted = request;
    const report = unpack<Report | null>(got.value);
    if (!report) {
      this.queue = undefined;
      this.status = undefined;
      return { now: null, key: 0 };
    }
    // A reply without rows refers to the request it acknowledged, even when reads overlap.
    const sent = report.queue;
    if (!held && !Array.isArray(sent)) return;
    const queue = sent ? { request, revision, rows: Array.isArray(sent) ? sent : changed(held!.rows, sent) } : held!;
    this.queue = queue;
    const status = { ...report, positionMs: 0, mixMs: 0, queue: queue.request };
    if (!same(this.status, status)) {
      this.status = status;
      this.redraw++;
    }
    return { now: { ...report, queue: queue.rows }, key: this.redraw };
  }
}
