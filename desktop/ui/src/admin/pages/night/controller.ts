import { night as en } from "./english";
import { move, WINDOW, type NightApi, type NightStatus } from "./api";

export type Decision = "taken" | "dropped";
export interface NightState {
  nodeId: string;
  status?: NightStatus; order: string[]; message?: string; report?: string;
  confirm?: { id: string; decision: Decision };
}

/**
 * The page's state, bound to one target node. A change of node clears the status, the draft order, the
 * report and any pending confirmation, and an answer asked for another node is dropped when it arrives.
 */
export class NightController {
  state: NightState;
  private listeners = new Set<() => void>();
  constructor(private api: NightApi, nodeId: string) { this.state = { nodeId, order: [] }; }

  subscribe = (listener: () => void) => { this.listeners.add(listener); return () => { this.listeners.delete(listener); }; };
  snapshot = () => this.state;
  private set(patch: Partial<NightState>) { this.state = { ...this.state, ...patch }; this.listeners.forEach(listener => listener()); }

  /** Points the page at another node (and its api); everything of the previous one is cleared. */
  target(nodeId: string, api: NightApi) {
    if (nodeId === this.state.nodeId && api === this.api) return;
    this.api = api;
    // Called while rendering: no notification, the render reads the new snapshot right after.
    this.state = { nodeId, order: [] };
  }

  private async guarded<T>(ask: (api: NightApi) => Promise<T>, accept: (answer: T) => void) {
    const { nodeId } = this.state, api = this.api;
    try {
      const answer = await ask(api);
      if (this.state.nodeId === nodeId && this.api === api) accept(answer);
    } catch { if (this.state.nodeId === nodeId && this.api === api) this.set({ message: en.failed }); }
  }

  /** The status reads asked so far: they answer in any order, and only the one asked last counts. */
  private asked = 0;
  private readFailed = false;
  private async status(accept: (status: NightStatus) => void) {
    const mine = ++this.asked, { nodeId } = this.state, api = this.api;
    const current = () => mine === this.asked && this.state.nodeId === nodeId && this.api === api;
    try {
      const status = await api.status();
      if (!current()) return;
      // A later read that answers takes back the failure said of an earlier one.
      if (this.readFailed && this.state.message === en.failed) this.set({ message: undefined });
      this.readFailed = false;
      accept(status);
    } catch {
      if (!current()) return;
      this.readFailed = true;
      this.set({ message: en.failed });
    }
  }

  load = () => this.status(status => this.set({ status, order: status.queue.map(task => task.id) }));
  /** The read when a pause has run out. Nobody asked for it, so an order moved and not yet saved stays. */
  reread = () => this.status(status => {
    const ids = status.queue.map(task => task.id), { order } = this.state;
    const moved = order.join() !== this.state.status?.queue.map(task => task.id).join();
    const kept = order.filter(id => ids.includes(id));
    this.set({ status, order: moved ? [...kept, ...ids.filter(id => !kept.includes(id))] : ids });
  });
  private act(work: (api: NightApi) => Promise<void>, ok: string) {
    return this.guarded(work, () => { this.set({ message: ok }); return this.load(); });
  }

  moveTask(index: number, by: -1 | 1) { this.set({ order: move(this.state.order, index, by) }); }
  saveOrder() { const order = this.state.order; return this.act(api => api.reorder!(order), en.saved); }
  setWindow(window: string) {
    if (!WINDOW.test(window)) { this.set({ message: en.windowBad }); return Promise.resolve(); }
    return this.act(api => api.setWindow(window), en.hoursSet);
  }
  togglePause() { const paused = this.state.status?.pausedUntil; return this.act(api => paused ? api.resume() : api.pause("8h"), paused ? en.resumed : en.paused); }
  readReport(name: string) { return this.guarded(api => api.report!(name), report => this.set({ report })); }
  /** A drop asks first: the first call shows the effect, the second one for the same task and node does it. */
  decide(id: string, decision: Decision) {
    const { confirm } = this.state;
    if (decision === "dropped" && !(confirm?.id === id && confirm.decision === decision)) {
      this.set({ confirm: { id, decision } });
      return Promise.resolve();
    }
    this.set({ confirm: undefined });
    return this.act(api => api.decide!(id, decision), en.decided(id, en[decision]));
  }
}
