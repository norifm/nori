import type { Now, QueueSong } from "./types";

/** What changed in the rows the page holds: how many of them stay at the start and at the end, the rows
 * between, and every row's place in the list. */
type Change = { start: number; end: number; rows: QueueSong[]; order: number[] };
type Report = Omit<Now, "queue"> & { queue: QueueSong[] | Change | null };

/** The rows after `change` to those `held`; a row that stays is the same object unless its place moved. */
function changed(held: QueueSong[], { start, end, rows, order }: Change) {
  const all = [...held.slice(0, start), ...rows, ...held.slice(held.length - end)];
  return all.map((row, at) => (row.index === order[at] ? row : { ...row, index: order[at] }));
}

/** What the page draws from the worker's playback reports. */
export class PlaybackReads {
  private asked = 0;
  private accepted = 0;
  private queue?: { request: number; revision: number; rows: QueueSong[] };

  /** A change to the library or its seals can change a row without moving the queue. */
  async read(revision: number, ask: (request: number, held?: number) => Promise<{ value: string } | null>) {
    const request = ++this.asked;
    const held = this.queue?.revision === revision ? this.queue : undefined;
    const got = await ask(request, held?.request);
    if (!got || request < this.accepted) return;
    this.accepted = request;
    const report = JSON.parse(got.value) as Report | null;
    if (!report) {
      this.queue = undefined;
      return { now: null, key: "null" };
    }
    // A reply without rows refers to the request it acknowledged, even when reads overlap.
    const sent = report.queue;
    if (!held && !Array.isArray(sent)) return;
    const queue = sent ? { request, revision, rows: Array.isArray(sent) ? sent : changed(held!.rows, sent) } : held!;
    this.queue = queue;
    const key = JSON.stringify({ ...report, positionMs: 0, queue: queue.request });
    return { now: { ...report, queue: queue.rows }, key };
  }
}
