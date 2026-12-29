/** Every simulated delay goes through the clock, scaled by `speed` (2 = twice as fast). It never touches the app's
 *  `Date.now`: freshness and the UI's own timers keep real time. Repeating timers (the poll loop) do not count for
 *  `idle()`; one-shot delays (a flash's stages, a slow answer) do. */
export class SimClock {
  speed: number;
  private pending = 0;
  private waiters: (() => void)[] = [];
  private repeats = new Set<ReturnType<typeof setInterval>>();

  constructor(speed = 1) { this.speed = speed > 0 ? speed : 1; }

  /** the wall time a simulated delay of `ms` takes */
  scaled(ms: number): number { return Math.max(0, Math.round(ms / this.speed)); }

  sleep(ms: number): Promise<void> {
    this.pending += 1;
    return new Promise((resolve) => {
      setTimeout(() => {
        this.pending -= 1;
        resolve();
        if (this.pending === 0) queueMicrotask(() => { if (this.pending === 0) this.flush(); });
      }, this.scaled(ms));
    });
  }

  /** a repeating timer at real time (the poll loop runs at the interval the app asked for) */
  every(ms: number, f: () => void): () => void {
    const id = setInterval(f, ms);
    this.repeats.add(id);
    return () => { clearInterval(id); this.repeats.delete(id); };
  }

  busy(): boolean { return this.pending > 0; }

  /** resolves once no one-shot delay is pending (checked again after a tick, so a chain of delays counts as one) */
  idle(): Promise<void> {
    if (this.pending === 0) return new Promise((r) => setTimeout(() => (this.pending === 0 ? r() : this.waiters.push(r)), 0));
    return new Promise((r) => { this.waiters.push(r); });
  }

  private flush() {
    setTimeout(() => {
      if (this.pending > 0) return;
      const w = this.waiters; this.waiters = [];
      w.forEach((f) => f());
    }, 20);
  }

  stopAll() { this.repeats.forEach((id) => clearInterval(id)); this.repeats.clear(); }
}
