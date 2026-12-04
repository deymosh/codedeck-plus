/**
 * One piece of work at a time, in call order: each starts once the previous
 * one settled, whether it succeeded or failed. A failure does not stop the
 * line — it still reaches its own caller, while the work queued behind it
 * runs as if the failed piece had succeeded.
 *
 * For edits that read-modify-write shared state — a settings file, a CLI's
 * store — where two overlapping runs would otherwise leave whichever
 * finished last.
 */
export class Serial {
  private tail: Promise<unknown> = Promise.resolve();

  /** Queue `work` behind everything already queued, answering with its own
   *  result (or its own rejection). */
  run<T>(work: () => Promise<T>): Promise<T> {
    const next = this.tail.then(work, work);
    this.tail = next.catch(() => {});
    return next;
  }
}
