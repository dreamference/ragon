// Several windows on the one app-server (specs/DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md §13; the
// pop-out of DESKTOP_PARITY §2.1 was the first): every window, a full one or a thread popped out,
// talks to the same `ragon app-server`, so no second agent process ever starts. Each
// window numbers its requests from 1, so this process tags every request id with its window and
// gives each answer back to the window that asked, untagged; notifications and the server's own
// requests go to every window (an approval answered in one is resolved in all by
// `serverRequest/resolved`). The protocol takes one `initialize` per connection: the first window's
// is sent, later windows get its answer from here, held until it comes when they ask before it has.
//
// A thread shown in two windows has one composer (`WindowHub`): the window that showed it first, or
// took it over, owns it; the others mirror the thread read-only. This process refuses a turn, a
// steer, an interrupt, a queue change or an answer to the thread's approvals from any other window,
// so two windows can never both send. No Electron here: windows.test.ts runs the routing cases of
// windows.vectors.json through it and the policy together.

import { SendQueues } from "./send-queue";

type Json = Record<string, unknown>;

const isObject = (value: unknown): value is Json => typeof value === "object" && value !== null && !Array.isArray(value);

const SEPARATOR = "␟";

export type Routed = { to: "all" } | { to: string };

/** A message from the server for one window or all, and the same answer for other windows (`RequestRouter.incoming`). */
export interface Delivery {
  to: string | "all";
  payload: unknown;
  also?: { to: string; payload: unknown }[];
}

export class RequestRouter {
  private initialized: unknown = null;

  /** Whether the server has answered an `initialize`. */
  get ready(): boolean {
    return this.initialized !== null;
  }

  /**
   * A window's outgoing message, ready for the server: a request's id tagged with the window;
   * `null` when this process answers it itself (a later window's `initialize`), with `reply` holding the answer.
   */
  outgoing(window: string, message: unknown): { send: unknown | null; reply: unknown | null } {
    if (!isObject(message)) return { send: message, reply: null };
    const method = typeof message.method === "string" ? message.method : null;
    if (method === "initialize" && "id" in message && this.initialized !== null) {
      return { send: null, reply: { id: message.id, result: this.initialized } };
    }
    // The first window's initialize is not answered yet (windows restored at launch): a second would be refused.
    if (method === "initialize" && "id" in message && this.initializeId !== null) {
      this.held.push({ window, id: message.id });
      return { send: null, reply: null };
    }
    // One for the connection, from whichever window is there to send it.
    if (method === "initialized" && !("id" in message) && this.initialized !== null) {
      if (this.acknowledged) return { send: null, reply: null };
      this.acknowledged = true;
    }
    if (method !== null && "id" in message) {
      const tagged = `${window}${SEPARATOR}${JSON.stringify(message.id)}`;
      if (method === "initialize") {
        this.initializeId = tagged;
      }
      return { send: { ...message, id: tagged }, reply: null };
    }
    return { send: message, reply: null };
  }

  /** An `initialized` has gone to this server. */
  private acknowledged = false;
  private initializeId: string | null = null;
  /** Later windows' initialize requests, held until the first one's answer: each window and its own id. */
  private held: { window: string; id: unknown }[] = [];

  /** Where a message from the server goes, and as what; `also`: the same answer for the windows held with it. */
  incoming(message: unknown): Delivery {
    if (!isObject(message) || typeof message.method === "string" || !("id" in message) || typeof message.id !== "string") {
      return { to: "all", payload: message };
    }
    const at = message.id.indexOf(SEPARATOR);
    if (at < 0) return { to: "all", payload: message };
    const window = message.id.slice(0, at);
    let id: unknown;
    try {
      id = JSON.parse(message.id.slice(at + SEPARATOR.length));
    } catch {
      return { to: "all", payload: message };
    }
    if (message.id !== this.initializeId) return { to: window, payload: { ...message, id } };
    // The answer to the initialize that was sent: kept for later windows, and given to those held.
    if ("result" in message) this.initialized = message.result;
    else this.initializeId = null;
    const also = this.held.map((entry) => ({ to: entry.window, payload: { ...message, id: entry.id } }));
    this.held = [];
    return also.length > 0 ? { to: window, payload: { ...message, id }, also } : { to: window, payload: { ...message, id } };
  }

  /** The server went away: the next window to initialize sends its own `initialize` again. */
  reset(): void {
    this.initialized = null;
    this.acknowledged = false;
    this.initializeId = null;
    this.held = [];
  }
}

/** A full window (Ask and Work), or a thread popped out into a window of its own. */
export type WindowKind = "full" | "popout";

/**
 * What only the composer's window may send for a thread: what starts, steers or stops a turn, or
 * changes what the thread will do next. Reading a thread, naming or archiving it, and terminals
 * (`command/exec*`, which name a process, not a thread) stay open to every window.
 */
export const COMPOSER_METHODS: ReadonlySet<string> = new Set([
  "turn/start",
  "turn/steer",
  "turn/interrupt",
  "thread/backgroundTerminals/clean",
  "thread/shellCommand",
  "review/start",
  "thread/compact/start",
  "thread/revert",
  "thread/queue/add",
  "thread/queue/update",
  "thread/queue/delete",
  "thread/queue/reorder",
  "thread/queue/start",
  "thread/goal/set",
  "thread/goal/clear",
]);

/** What each window is told about the composers (the `windows` message): itself, each thread's owner, and who answers for the rest. */
export interface WindowsState {
  /** This window's id. */
  self: string;
  /** Each thread shown somewhere, and the window whose composer it is. */
  owners: Record<string, string>;
  /** The window that answers the server's requests for a thread no window owns (the most recent full window), or null. */
  fallback: string | null;
  /** Messages that were not sent wait for this window to take them (send-queue.ts); absent when there are none. */
  returned?: true;
}

interface Entry {
  kind: WindowKind;
  /** The thread the window shows, or null. */
  thread: string | null;
}

const threadOf = (message: Json): string | null => {
  const params = isObject(message.params) ? message.params : null;
  return params && typeof params.threadId === "string" ? params.threadId : null;
};

export class WindowHub {
  private readonly router = new RequestRouter();
  private readonly windows = new Map<string, Entry>();
  /** Window ids, least recently focused first. */
  private order: string[] = [];
  private readonly owners = new Map<string, string>();
  /** The server's requests waiting for an answer, by id (as JSON), with the thread each is about. */
  private readonly asked = new Map<string, string>();
  /** What the windows sent and the server has not answered yet. */
  readonly sends = new SendQueues({
    open: (window) => this.windows.has(window), owner: (thread) => this.owner(thread), front: () => this.mostRecent(),
  });

  /** A window opened. */
  open(id: string, kind: WindowKind): void {
    this.windows.set(id, { kind, thread: null });
    this.order = [...this.order.filter((entry) => entry !== id), id];
  }

  /** A window closed: its threads pass to the most recent window still showing them, or to none. */
  close(id: string): void {
    this.windows.delete(id);
    this.order = this.order.filter((entry) => entry !== id);
    for (const [thread, owner] of [...this.owners]) if (owner === id) this.release(thread);
    this.sends.closed(id);
  }

  /** A window's page is gone or is loaded again: the window stays, and what the page before had sent is nobody's to follow. */
  pageGone(id: string): void {
    this.sends.closed(id);
  }

  /** A window came to the front. */
  focus(id: string): void {
    if (!this.windows.has(id)) return;
    this.order = [...this.order.filter((entry) => entry !== id), id];
  }

  /**
   * A window shows `thread` (or none). It owns the thread's composer when no window does, or when
   * it asks to take it (`take`: a thread popped out, or "Use the composer here").
   */
  show(id: string, thread: string | null, take = false): void {
    const entry = this.windows.get(id);
    if (!entry) return;
    const before = entry.thread;
    entry.thread = thread;
    if (before !== null && before !== thread && this.owners.get(before) === id) this.release(before);
    if (thread === null) return;
    if (take || !this.owners.has(thread)) this.owners.set(thread, id);
  }

  /** The window whose composer `thread` is, or null when no window shows it. */
  owner(thread: string): string | null {
    return this.owners.get(thread) ?? null;
  }

  /** Whether another window holds that thread's composer. */
  composerElsewhere(id: string, thread: string): boolean {
    const owner = this.owners.get(thread);
    return owner !== undefined && owner !== id;
  }

  /** The thread a window shows. */
  shown(id: string): string | null {
    return this.windows.get(id)?.thread ?? null;
  }

  kind(id: string): WindowKind | null {
    return this.windows.get(id)?.kind ?? null;
  }

  /** The most recently focused window of one of `kinds`, or null. */
  mostRecent(kinds: readonly WindowKind[] = ["full"]): string | null {
    for (let index = this.order.length - 1; index >= 0; index--) {
      const id = this.order[index];
      const entry = this.windows.get(id);
      if (entry && kinds.includes(entry.kind)) return id;
    }
    return null;
  }

  /** What window `id` is told. */
  state(id: string): WindowsState {
    return { self: id, owners: Object.fromEntries(this.owners), fallback: this.mostRecent(["full", "popout"]),
      ...(this.sends.waitsFor(id) ? { returned: true as const } : {}) };
  }

  private release(thread: string): void {
    this.owners.delete(thread);
    for (let index = this.order.length - 1; index >= 0; index--) {
      const id = this.order[index];
      const entry = this.windows.get(id);
      if (entry && entry.thread === thread) {
        this.owners.set(thread, id);
        return;
      }
    }
  }

  /**
   * A window's message for the server, routed (`RequestRouter.outgoing`); throws when the window
   * may not send it: a composer method or an answer about a thread whose composer is elsewhere.
   * Only a message that this window had sent while it had the composer still goes, in its turn (send-queue.ts).
   */
  outgoing(id: string, message: unknown): { send: unknown | null; reply: unknown | null } {
    const entry = this.windows.get(id);
    if (!entry) throw new Error("only the app's windows talk to the agent");
    const sent = isObject(message) ? this.sends.carried(id, message) : null;
    if (isObject(message)) {
      const method = typeof message.method === "string" ? message.method : null;
      if (method !== null && COMPOSER_METHODS.has(method)) {
        const thread = threadOf(message);
        const owner = thread === null ? null : this.owners.get(thread);
        if (thread !== null && owner !== undefined && owner !== null && owner !== id && !sent) {
          throw new Error(`the composer of this thread is in another window: ${method} is sent from there`);
        }
      }
      if (method === null && "id" in message && ("result" in message || "error" in message)) {
        const key = JSON.stringify(message.id);
        const thread = this.asked.get(key);
        if (thread !== undefined) {
          const owner = this.owners.get(thread);
          if (owner !== undefined && owner !== id) throw new Error("the composer of this thread is in another window: it answers there");
          this.asked.delete(key);
        }
      }
    }
    const routed = this.router.outgoing(id, message);
    if (sent && isObject(routed.send)) this.sends.asks(sent, routed.send.method, routed.send.id);
    return routed;
  }

  /** Where a message from the server goes, and as what; remembers which thread each server request is about. */
  incoming(message: unknown): Delivery {
    if (isObject(message) && typeof message.method === "string") {
      if ("id" in message) {
        const thread = threadOf(message);
        if (thread !== null) this.asked.set(JSON.stringify(message.id), thread);
      } else if (message.method === "serverRequest/resolved" && isObject(message.params) && "requestId" in message.params) {
        this.asked.delete(JSON.stringify(message.params.requestId));
      }
    }
    if (isObject(message)) this.sends.hears(message);
    const delivery = this.router.incoming(message);
    if (this.router.ready) this.sends.serverBack();
    return delivery;
  }

  /** The server went away: routing starts again; who shows what stays. */
  reset(): void {
    this.router.reset();
    this.asked.clear();
    this.sends.serverGone();
  }
}
