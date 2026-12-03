/** What the page needs from the primary: the Night Shift actions of ADMIN_UI §7.9 plus the reorder, report and decide actions (§15.4 F3). */
export interface NightTask { id: string; text: string; status: string; decision?: "taken" | "dropped" }
export interface NightStatus { enabled: boolean; window: string; pausedUntil?: string; queue: NightTask[]; finished: NightTask[]; reports: string[] }

export interface NightApi {
  status(): Promise<NightStatus>;
  reorder(ids: string[]): Promise<void>;
  setWindow(window: string): Promise<void>;
  pause(duration: string): Promise<void>;
  resume(): Promise<void>;
  report(name: string): Promise<string>;
  decide(id: string, decision: "taken" | "dropped"): Promise<void>;
}

export const WINDOW = /^([01]\d|2[0-3]):[0-5]\d-([01]\d|2[0-3]):[0-5]\d$/;

/** Moves one entry by `by` places; the list is returned unchanged at either end. */
export function move(ids: string[], index: number, by: -1 | 1): string[] {
  const to = index + by;
  if (index < 0 || index >= ids.length || to < 0 || to >= ids.length) return ids;
  const next = [...ids];
  [next[index], next[to]] = [next[to], next[index]];
  return next;
}

/** A mocked primary for tests: the state lives in memory, a decision is accepted once. */
export function mockNight(initial?: Partial<NightStatus>): NightApi & { state: NightStatus; calls: string[] } {
  const state: NightStatus = {
    enabled: true, window: "22:00-06:00",
    queue: [{ id: "t1", text: "first", status: "queued" }, { id: "t2", text: "second", status: "queued" }, { id: "t3", text: "third", status: "interrupted" }],
    finished: [{ id: "t0", text: "done earlier", status: "done" }],
    reports: ["2026-12-02.md", "2026-12-01.md"], ...initial,
  };
  const calls: string[] = [];
  return {
    state, calls,
    async status() { return structuredClone(state); },
    async reorder(ids) {
      calls.push("reorder");
      const have = state.queue.map(task => task.id).sort().join();
      if ([...ids].sort().join() !== have) throw new Error("order");
      state.queue = ids.map(id => state.queue.find(task => task.id === id)!);
    },
    async setWindow(window) { calls.push("window"); if (!WINDOW.test(window)) throw new Error("window"); state.window = window; },
    async pause(duration) { calls.push("pause"); state.pausedUntil = duration; },
    async resume() { calls.push("resume"); state.pausedUntil = undefined; },
    async report(name) { if (!state.reports.includes(name)) throw new Error("report"); return `# ${name}`; },
    async decide(id, decision) {
      calls.push(decision);
      const task = state.finished.find(item => item.id === id);
      if (!task || task.decision) throw new Error("decided");
      task.decision = decision;
    },
  };
}
