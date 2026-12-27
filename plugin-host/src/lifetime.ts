import { send } from "./pipes.ts";

export const checkEvery = 60_000;
export const heavyAfter = 600;

export function heldMemory(limit: number, uptime: number, rss: () => number, collect: () => void) {
  if (uptime < heavyAfter || rss() <= limit) return;
  collect();
  const held = rss();
  if (held > limit) return Math.round(held);
}

export function watchMemory(limit: number) {
  if (!limit) return;
  const rss = () => process.memoryUsage().rss / 1048576;
  const timer = setInterval(() => {
    const count = heldMemory(limit, process.uptime(), rss, () => Bun.gc(true));
    if (count === undefined) return;
    clearInterval(timer);
    void send({ v: "1", type: "heavy", count });
  }, checkEvery);
  timer.unref();
}

// E2 starts a renewal before requesting a token and completes it after durable save.
export class Renewals {
  private count = 0;
  private closed = false;
  private readonly drained = Promise.withResolvers<void>();

  constructor(private readonly report: (count: number) => Promise<void>) {}

  begin() {
    if (this.closed) throw new Error("Host closing");
    void this.report(++this.count);
    let saved = false;
    return async () => {
      if (saved) return;
      saved = true;
      await this.report(--this.count);
      if (this.closed && !this.count) this.drained.resolve();
    };
  }

  close() {
    this.closed = true;
    if (!this.count) this.drained.resolve();
    return this.drained.promise;
  }
}
