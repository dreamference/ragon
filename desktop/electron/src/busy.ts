// Which threads work now, from the server's own notifications. It needs no package, so the page's tests use it from a
// checkout where only the page's packages are installed (#6451).

import fs from "node:fs";
import path from "node:path";

const isObject = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value);

/** The threads with a turn running, from the server's own notifications, and the marker that tells Night Shift about them (§8.3). */
export class BusyTracker {
  private readonly threads = new Set<string>();
  /** Threads the server called active: it says so to every client, also to one that does not follow the thread. */
  private readonly active = new Set<string>();

  /** Notes a notification. Returns true when the set of busy threads changed. */
  observe(method: string, params: unknown): boolean {
    const thread = isObject(params) && typeof params.threadId === "string" ? params.threadId : null;
    if (thread === null) return false;
    switch (method) {
      case "turn/started":
        if (this.threads.has(thread)) return false;
        this.threads.add(thread);
        return true;
      case "turn/completed":
      case "thread/closed":
        this.active.delete(thread);
        return this.threads.delete(thread);
      case "thread/status/changed":
        if (isObject(params) && isObject(params.status) && params.status.type === "active") this.active.add(thread);
        else this.active.delete(thread);
        return false;
      default:
        return false;
    }
  }

  /** Whether the thread works now, by what the server said last. */
  isWorking(thread: string): boolean {
    return this.threads.has(thread) || this.active.has(thread);
  }

  get isBusy(): boolean {
    return this.threads.size > 0;
  }

  /** The marker's contents: the busy threads, for a person reading the folder. */
  markerText(): string {
    return JSON.stringify({ threads: [...this.threads].sort() });
  }

  /** Writes the marker while a turn runs and removes it when none does. */
  syncMarker(marker: string): void {
    if (this.isBusy) {
      fs.mkdirSync(path.dirname(marker), { recursive: true });
      fs.writeFileSync(marker, this.markerText());
    } else {
      fs.rmSync(marker, { force: true });
    }
  }
}
