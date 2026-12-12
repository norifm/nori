import type { Now, QueueSong } from "./types";

type Report = Omit<Now, "queue"> & { queue: QueueSong[] | null };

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
    const queue = report.queue ? { request, revision, rows: report.queue } : held;
    if (!queue) return;
    this.queue = queue;
    const key = JSON.stringify({ ...report, positionMs: 0, queue: queue.request });
    return { now: { ...report, queue: queue.rows }, key };
  }
}
