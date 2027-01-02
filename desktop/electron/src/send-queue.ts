// What was sent to a chat and is not answered yet, for all windows of the app (tracker #6311): one lane per chat, here in the main
// process. A window hands a message over at Enter, prepares it when its turn comes, and says how it ended; the next one of that chat,
// from whichever window, has its turn only then. What was not sent comes back together and in order: to the window that has the chat's
// composer by now. `WindowHub` (windows.ts) owns this and tells it of every window, request, answer and server exit. No Electron here.

/** A file as it is kept for another window: where it is on disk, a long paste's text, or its bytes (base64, `send-queue/files`). */
export interface QueuedFile {
  name: string;
  kind: "image" | "file";
  mime: string;
  path: string | null;
  text?: string;
  data?: string;
}

export interface QueuedMessage {
  /** The window's random id for it, which the server keeps with the message (`clientUserMessageId`). */
  id: string;
  /** Null until a new chat is there. */
  chat: string | null;
  /** Whose it is (the page's `accountKey`): "" for nobody signed in, null when no account was known yet. */
  account: string | null;
  /** It ends with its question, and its question with its window. */
  incognito: boolean;
  /** Whether it reaches the server as a message with `id`; otherwise (a command, a cloud task) nobody can look it up. */
  message: boolean;
  words: string;
  files: QueuedFile[];
  /** What the page needs to list it when it has no chat; not read here. */
  about: unknown;
}

/** A message that was not sent, and why; `error` is null when that has been said already. */
export interface ReturnedMessage extends QueuedMessage {
  error: string | null;
  /** Which page of the window it is offered to: that one puts it back, with `send-queue/restore`, and no other. */
  page: number;
}

export type SendQueueMessage =
  | { type: "send-queue/put"; message: QueuedMessage }
  | { type: "send-queue/files"; id: string; files: QueuedFile[] }
  | { type: "send-queue/join"; id: string; chat: string }
  /** `error`: absent when it was sent, null when the user was told already. */
  | { type: "send-queue/settle"; id: string; error?: string | null }
  | { type: "send-queue/take" }
  /** What `settle` and `take` gave stays here until the page has it: it asks which it may put back, and says with `done` that it has,
   * or with null that it could not. What its composer's move to another window took from it in between, it takes out again. */
  | { type: "send-queue/restore"; ids: string[]; page: number; done: boolean | null };

/** The answer to `put`, when the message's turn has come: the turn that the chat's last message started, when it has not ended. */
export interface SendTurn { turn: string | null }
/** The answer to `settle`: what comes back to this window now, and whether it is not known yet if the server has this one. */
export interface Settled { back: ReturnedMessage[]; unsure: boolean }

/** Whether the server has the message `id` in `chat`; null when it does not say. */
export type LookUp = (chat: string, id: string) => Promise<boolean | null>;

export const WINDOW_CLOSED = "Its window was closed or loaded again before this message was sent.";
export const MAYBE_DONE = "Its window was closed or loaded again while this was carried out. Look whether it was done before you send it again.";
export const MAYBE_SENT = "The agent ended before it answered, and it cannot be told whether it has this message. Look in the chat before you send it again.";
const NOT_RECEIVED = "The agent ended before it had this message.";

interface Entry {
  /** Its number, in the order of Enter. */
  at: number;
  message: QueuedMessage;
  window: string;
  /** The page that wrote it is gone, though its window may be there with another one. */
  left: boolean;
  /** `asked`: on its way to the server; `accepted`: the server has it; `unsure`: the server ended without an answer. */
  state: "waits" | "turn" | "asked" | "accepted" | "unsure";
  /** The id under which it went to the server. */
  request: unknown;
  starts: boolean;
  go: (turn: SendTurn) => void;
}
interface Back {
  at: number;
  message: QueuedMessage;
  window: string;
  error: string | null;
  unsure: boolean;
  /** The page it was offered to last, and whether that one puts it back now. */
  offer?: { window: string; page: number; restores: boolean };
  /** The page that could not put it back, and how often. */
  failed?: { window: string; page: number; times: number };
}
interface Lane { entries: Entry[]; back: Back[] }

/** What is known of the windows: whether one is open, whose composer a chat is, and the full window in front. */
export interface Windows {
  open: (window: string) => boolean;
  owner: (chat: string) => string | null;
  front: () => string | null;
}

/** How often one page is offered a message that it cannot put back. */
const TRIES = 3;

/** The requests that carry a message. */
const CARRY: ReadonlySet<string> = new Set(["turn/start", "turn/steer", "thread/queue/add"]);

export class SendQueues {
  private readonly lanes = new Map<string, Lane>();
  private readonly entries = new Map<string, Entry>();
  /** Not sent, and not put back by a page yet, oldest first. */
  private returned: Back[] = [];
  /** Which window's page has put a message back: it may ask again when it did not hear the answer. */
  private readonly restored = new Map<string, string>();
  /** Messages settled by a page that is still there, in case it did not hear the answer and asks again. */
  private readonly settled = new Map<string, { window: string; unsure: boolean }>();
  /** The turn each chat's last message started, until it ends; and the last one that ended, as its answer may come after that. */
  private readonly turns = new Map<string, string>();
  private readonly ended = new Map<string, string>();
  /** How many pages of a window are gone: with its id, which page it is. */
  private readonly pages = new Map<string, number>();
  private serverUp = true;
  private count = 0;
  /** Whether everything since the queue was empty last was sent. */
  private allSent = true;
  /** Called when nothing is on its way any more: whether all of it was sent. */
  private idle: ((sent: boolean) => void)[] = [];
  /** Told when a window may have something to take (`waitsFor`). */
  changed: () => void = () => {};

  constructor(private readonly windows: Windows) {}

  /** Whether something sent to this chat is not settled yet, from any window. */
  has(chat: string): boolean {
    return this.lanes.has(chat);
  }

  /** Whether anything at all is not settled, or is not offered to a page yet. */
  get busy(): boolean {
    return this.entries.size > 0 || this.returned.some((back) => !this.offered(back));
  }

  /** Waits until everything was sent, at most `ms`; false when something was not. */
  sent(ms: number): Promise<boolean> {
    if (!this.entries.size) return Promise.resolve(!this.busy);
    return new Promise((resolve) => {
      const timer = setTimeout(() => resolve(false), ms);
      this.idle.push((sent) => { clearTimeout(timer); resolve(sent); });
    });
  }

  async handle(window: string, message: SendQueueMessage, lookUp: LookUp): Promise<unknown> {
    switch (message.type) {
      case "send-queue/put": return this.put(window, message.message);
      case "send-queue/files": {
        const entry = this.entries.get(message.id);
        if (entry?.window === window) entry.message.files = message.files;
        return null;
      }
      case "send-queue/join": return this.join(window, message.id, message.chat);
      case "send-queue/settle": return this.settle(window, message.id, message.error);
      case "send-queue/take": return this.take(window, lookUp);
      case "send-queue/restore": return this.restore(window, message);
    }
  }

  /** Takes a message in at once; resolves when its turn has come. */
  private put(window: string, message: QueuedMessage): Promise<SendTurn> {
    const { chat } = message;
    if (!message.id || this.entries.has(message.id)) throw new Error("a message is sent once");
    const owner = chat === null ? null : this.windows.owner(chat);
    if (owner !== null && owner !== window) throw new Error("the composer of this thread is in another window: it is sent from there");
    return new Promise((go) => {
      const entry: Entry = { at: this.count++, message: { ...message }, window, left: false, state: "waits", request: null, starts: false, go };
      const lane = (chat !== null && this.lanes.get(chat)) || { entries: [], back: [] };
      if (chat !== null) this.lanes.set(chat, lane);
      lane.entries.push(entry);
      this.entries.set(message.id, entry);
      this.advance(lane);
    });
  }

  /** The new chat of a message is there: what is sent to that chat waits for it too. */
  private join(window: string, id: string, chat: string): null {
    const entry = this.entries.get(id);
    if (entry?.window !== window || entry.message.chat !== null) return null;
    entry.message.chat = chat;
    if (!this.lanes.has(chat)) this.lanes.set(chat, this.laneOf(entry));
    return null;
  }

  private settle(window: string, id: string, error?: string | null): Settled {
    const entry = this.entries.get(id);
    if (!entry) {
      const before = this.settled.get(id);
      if (before?.window !== window) return { back: [], unsure: false };
      const page = this.pageOf(window);
      for (const one of this.returned) {
        if (one.offer?.window === window && one.offer.page === page && !one.offer.restores) one.offer = undefined;
      }
      const back = this.ready(window, false).map((one) => this.offer(one, window, one.error));
      this.tell();
      return { back, unsure: before.unsure };
    }
    if (entry.window !== window) return { back: [], unsure: false };
    // Without the server's answer a failure does not say that the server has not got it.
    const unsure = error !== undefined && (entry.state === "unsure" || entry.state === "asked");
    if (!entry.left) this.settled.set(id, { window, unsure });
    if (error === undefined || entry.state === "accepted") this.end(entry);
    else this.end(entry, error, unsure);
    const back = this.ready(window, false).map((one) => this.offer(one, window, one.error));
    this.tell();
    return { back, unsure };
  }

  /** Gives a window what came back for it; what the server may have is looked up first. */
  private async take(window: string, lookUp: LookUp): Promise<ReturnedMessage[]> {
    const page = this.pageOf(window);
    const asked = this.ready(window, this.serverUp);
    const found = await Promise.all(asked.map(async ({ message, unsure }) =>
      (unsure && message.chat !== null && message.message ? lookUp(message.chat, message.id).catch(() => null) : unsure ? null : false)));
    // They stayed in `returned`: the page may be gone by now, or the composer in another window, which takes them then.
    const here = this.windows.open(window) && this.pageOf(window) === page;
    return asked.flatMap((back, index) => {
      const had = found[index] === true;
      if (!this.returned.includes(back) || this.offered(back) || !(had || (here && this.goesTo(back) === window))) return [];
      if (!had) return [this.offer(back, window, !back.unsure ? back.error : found[index] === null ? MAYBE_SENT : NOT_RECEIVED)];
      this.returned.splice(this.returned.indexOf(back), 1);
      return [];
    });
  }

  private offer(back: Back, window: string, error: string | null): ReturnedMessage {
    const page = this.pageOf(window);
    back.offer = { window, page, restores: false };
    return { ...back.message, error, page };
  }

  /**
   * Whether a page that is there has it or is about to: it is offered to nobody else. Until that page says that it has put it back, the
   * composer may still go to another window, and the message with it; from then on it is like words typed there.
   */
  private offered(back: Back): boolean {
    const { offer } = back;
    return offer !== undefined && this.windows.open(offer.window) && this.pageOf(offer.window) === offer.page
      && (offer.restores ? !this.elsewhere(back, offer.window) : this.goesTo(back) === offer.window);
  }

  /** Whether another window has the composer of its chat. */
  private elsewhere({ message: { chat } }: Back, window: string): boolean {
    const owner = chat === null ? null : this.windows.owner(chat);
    return owner !== null && owner !== window;
  }

  /**
   * The ids of what this page may put back now, each once; with `done`, of what it has put back, which is its own from then on. What is
   * not among them is offered anew, also to this page when the composer comes back to it; with null, everything it asks about is.
   */
  private restore(window: string, { ids, page, done }: { ids: string[]; page: number; done: boolean | null }): string[] {
    const asked = this.returned.filter((back) => ids.includes(back.message.id) && back.offer?.window === window && back.offer.page === page
      && (done === null || back.offer.restores === done));
    if (done === null) {
      for (const back of asked) {
        const before = back.failed?.window === window && back.failed.page === page ? back.failed.times : 0;
        back.failed = { window, page, times: before + 1 };
        back.offer = undefined;
      }
      this.tell();
      return asked.map((back) => back.message.id);
    }
    const its = asked.filter((back) => this.offered(back));
    for (const back of asked) back.offer = its.includes(back) ? { window, page, restores: true } : undefined;
    if (!done) return its.map((back) => back.message.id);
    this.returned = this.returned.filter((back) => !its.includes(back));
    for (const back of its) {
      this.restored.set(back.message.id, window);
      this.settled.delete(back.message.id);
    }
    if (its.length < asked.length) this.tell();
    return page === this.pageOf(window) ? ids.filter((id) => this.restored.get(id) === window) : [];
  }

  /** Whether something came back that this window is the one to take. */
  waitsFor(window: string): boolean {
    return this.ready(window, this.serverUp).length > 0;
  }

  /** What of `returned` goes to `window`, and was not offered to its page yet. */
  private ready(window: string, unsure: boolean): Back[] {
    return this.returned.filter((back) => !this.offered(back) && this.goesTo(back) === window && (unsure || !back.unsure)
      && !(back.failed?.window === window && back.failed.page === this.pageOf(window) && back.failed.times >= TRIES));
  }

  /** The window that gets a message back: the one with its chat's composer, else its own, else for a new chat the one in front. */
  private goesTo({ message: { chat }, window }: Back): string | null {
    return (chat !== null ? this.windows.owner(chat) : null)
      ?? (this.windows.open(window) ? window : chat === null ? this.windows.front() : null);
  }

  private pageOf(window: string): number {
    return this.pages.get(window) ?? 0;
  }

  private laneOf(entry: Entry): Lane {
    for (const lane of this.lanes.values()) if (lane.entries.includes(entry)) return lane;
    // A new chat's first message is alone.
    return { entries: [entry], back: [] };
  }

  /** The first one of a lane has its turn. */
  private advance(lane: Lane): void {
    const [first] = lane.entries;
    if (first?.state !== "waits") return;
    first.state = "turn";
    first.go({ turn: (first.message.chat !== null && this.turns.get(first.message.chat)) || null });
  }

  /** A message is settled: sent, or not sent because of `error`. */
  private end(entry: Entry, error?: string | null, unsure = false): void {
    const lane = this.laneOf(entry);
    lane.entries.splice(lane.entries.indexOf(entry), 1);
    this.entries.delete(entry.message.id);
    if (error !== undefined) this.allSent = false;
    if (!this.entries.size) {
      const sent = this.allSent;
      this.allSent = true;
      for (const tell of this.idle.splice(0)) tell(sent);
    }
    if (error !== undefined) lane.back.push({ at: entry.at, message: entry.message, window: entry.window, error, unsure });
    if (lane.entries.length) return this.advance(lane);
    for (const [chat, held] of this.lanes) if (held === lane) this.lanes.delete(chat);
    this.returned.push(...lane.back.sort((one, other) => one.at - other.at));
  }

  private tell(): void {
    if (this.returned.length) this.changed();
  }

  /**
   * The message whose request this is, or null when the request carries none of the queue's. Such a message goes to its own chat, from the
   * window that wrote it, in its turn, once: also when another window has taken the composer since.
   */
  carried(window: string, message: Record<string, unknown>): Entry | null {
    const params = (typeof message.params === "object" && message.params !== null ? message.params : {}) as Record<string, unknown>;
    const entry = typeof params.clientUserMessageId === "string" ? this.entries.get(params.clientUserMessageId) : undefined;
    if (!entry) return null;
    if (entry.window !== window || entry.state !== "turn" || !entry.message.message || entry.message.chat === null
      || entry.message.chat !== params.threadId || typeof message.method !== "string" || !CARRY.has(message.method) || !("id" in message)) {
      throw new Error("it is not this message's turn");
    }
    return entry;
  }

  /** Its request goes to the server now, under this id. */
  asks(entry: Entry, method: unknown, request: unknown): void {
    entry.state = "asked";
    entry.request = request;
    entry.starts = method === "turn/start";
  }

  /** That request did not go out after all. */
  notAsked(request: unknown): void {
    for (const entry of this.entries.values()) {
      if (entry.state !== "asked" || entry.request !== request) continue;
      entry.state = "turn";
      if (this.alone(entry)) this.end(entry, WINDOW_CLOSED);
      return this.tell();
    }
  }

  /** A message of the server, seen before the windows see it. */
  hears(message: Record<string, unknown>): void {
    if (message.method === "turn/completed") {
      const { threadId, turn } = (message.params ?? {}) as { threadId?: unknown; turn?: { id?: unknown } };
      if (typeof threadId !== "string" || typeof turn?.id !== "string") return;
      this.ended.set(threadId, turn.id);
      if (this.turns.get(threadId) === turn.id) this.turns.delete(threadId);
      return;
    }
    if (typeof message.method === "string" || !("id" in message)) return;
    const entry = [...this.entries.values()].find(({ state, request }) => state === "asked" && request === message.id);
    if (!entry) return;
    const chat = entry.message.chat!;
    const refused = message.error as { message?: unknown } | null | undefined;
    entry.state = refused ? "turn" : "accepted";
    const turn = (message.result as { turn?: { id?: unknown; status?: unknown } } | null | undefined)?.turn;
    if (!refused && entry.starts && typeof turn?.id === "string" && turn.status === "inProgress" && this.ended.get(chat) !== turn.id) this.turns.set(chat, turn.id);
    // Its window is there to say how it ended, unless it was closed since.
    if (!this.alone(entry)) return;
    if (refused) this.end(entry, typeof refused.message === "string" ? refused.message : "the server refused the request");
    else this.end(entry);
    this.tell();
  }

  /** Whether no page is there any more to say how it ended. */
  private alone(entry: Entry): boolean {
    return entry.left || !this.windows.open(entry.window);
  }

  /**
   * A window was closed, or its page is gone or loaded again: what it had not sent comes back, to another window or to its new page, and
   * what is on its way waits for the server's answer.
   */
  closed(window: string): void {
    this.pages.set(window, this.pageOf(window) + 1);
    for (const [id, by] of this.restored) if (by === window) this.restored.delete(id);
    for (const [id, by] of this.settled) if (by.window === window) this.settled.delete(id);
    // The last ones first: none of them gets a turn that its window cannot use.
    for (const entry of [...this.entries.values()].reverse()) {
      if (entry.window !== window) continue;
      entry.left = true;
      if (entry.state === "asked") continue;
      if (entry.state === "accepted" || entry.message.incognito) this.end(entry);
      else if (entry.state === "unsure") this.end(entry, MAYBE_SENT, true);
      else this.end(entry, entry.state === "turn" && !entry.message.message ? MAYBE_DONE : WINDOW_CLOSED);
    }
    this.returned = this.returned.filter((back) => back.window !== window || !back.message.incognito);
    this.tell();
  }

  /** The server went away: whether it had what it did not answer is asked of the next one. */
  serverGone(): void {
    this.serverUp = false;
    this.turns.clear();
    this.ended.clear();
    for (const entry of [...this.entries.values()]) {
      if (entry.state !== "asked") continue;
      entry.state = "unsure";
      if (this.alone(entry)) this.end(entry, MAYBE_SENT, true);
    }
    this.tell();
  }

  /** The server answers again. */
  serverBack(): void {
    if (this.serverUp) return;
    this.serverUp = true;
    this.tell();
  }
}
