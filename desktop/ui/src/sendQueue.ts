// The one queue of each chat for what is sent to it (tracker #6311). A message has left the composer when it gets here, and stays
// here until the server has answered: the next one of its chat goes out only then. Messages that were not sent come back together
// when the chat's queue is empty, in the order they were typed. No React here; App.tsx says how one is sent and where it comes back to.
// In the desktop app the queue is the main process's, one for all windows (`AppSendQueue`); a page without one has its own (`SendQueue`).
import type { QueuedFile, QueuedMessage, ReturnedMessage, SendTurn, Settled } from "../../electron/src/send-queue";

/** A message that was not sent, and why. */
export interface Refused<M> {
  message: M;
  error: unknown;
}

interface Lane<M> {
  /** How many are in it, the one on its way included. */
  held: number;
  /** Settles when the last one sent to it has been answered. */
  last: Promise<void> | null;
  refused: Refused<M>[];
}

/** What `deliver` gets: how to say which chat a new one became, and in the app the message's id and the turn that runs in its chat. */
export interface Turn {
  joins: (chat: string) => void;
  id?: string;
  running?: string | null;
}

export interface Sends<M> {
  /** Whether something sent to this chat is not answered yet. */
  has(chat: string): boolean;
  /**
   * Sends `message` after everything sent to `chat` before it; `chat` is null for one that starts a chat. `deliver` resolves with
   * the server's answer and throws when the message was not sent; it calls `joins` once the new chat is there, so that what is sent
   * to that chat waits too. Resolves when the message is settled.
   */
  send(chat: string | null, message: M, deliver: (turn: Turn) => Promise<void>): Promise<void>;
}

export class SendQueue<M> implements Sends<M> {
  private readonly lanes = new Map<string, Lane<M>>();

  /** `giveBack` is the only way back for messages that were not sent. */
  constructor(private readonly giveBack: (refused: Refused<M>[]) => void) {}

  has(chat: string): boolean {
    return this.lanes.has(chat);
  }

  send(chat: string | null, message: M, deliver: (turn: Turn) => Promise<void>): Promise<void> {
    const lane: Lane<M> = (chat !== null && this.lanes.get(chat)) || { held: 0, last: null, refused: [] };
    const joins = (joined: string) => { if (!this.lanes.has(joined)) this.lanes.set(joined, lane); };
    if (chat !== null) joins(chat);
    const ahead = lane.last;
    lane.held++;
    const settle = async () => {
      try {
        if (ahead) await ahead;
        await deliver({ joins });
      } catch (error) {
        lane.refused.push({ message, error });
      }
      if (--lane.held > 0) return;
      for (const [name, held] of this.lanes) if (held === lane) this.lanes.delete(name);
      if (lane.refused.length) this.giveBack(lane.refused);
    };
    lane.last = settle();
    return lane.last;
  }
}

/** The main process's side (bridge.ts `sendQueue`). */
export interface Port {
  put(message: QueuedMessage): Promise<SendTurn | null>;
  files(id: string, files: QueuedFile[]): Promise<void>;
  join(id: string, chat: string): Promise<void>;
  settle(id: string, outcome: { error?: string | null }): Promise<Settled | null>;
  take(): Promise<ReturnedMessage[] | null>;
  restore(ids: string[], page: number, done: boolean | null): Promise<string[] | null>;
}

/** What the page says about its messages. */
export interface Kind<M> {
  id(): string;
  pack(message: M): Omit<QueuedMessage, "id" | "chat">;
  /** The files with their bytes. */
  packed(message: M): Promise<QueuedFile[]>;
  /** One that another window wrote. */
  unpack(returned: ReturnedMessage): M;
  /** What to tell the user, or null when that was done. */
  reason(error: unknown): string | null;
  /** The reverse, for what comes back. */
  error(reason: string | null): unknown;
  giveBack(refused: Refused<M>[]): void;
  /** The same for messages of one chat that may have to go again: what it returns is told whether they stay. */
  putBack(refused: Refused<M>[]): (stays: boolean) => void;
  /** The agent ended before it answered this one: it comes back when the agent is there again and has not got it. */
  unsure(message: M): void;
}

/** The queue of the main process, as one window uses it. It may give this window what another one wrote, and another one what this wrote. */
export class AppSendQueue<M> implements Sends<M> {
  private readonly chats = new Map<string, number>();
  /** This window's own messages that were not sent, until they come back to it. */
  private readonly mine = new Map<string, M>();
  /** Steps that still owe the main process an answer, run in order when it can be reached again. */
  private readonly pending: (() => Promise<void>)[] = [];
  /** What came back before is here, or is not to be. */
  private before: Promise<void> = Promise.resolve();

  constructor(private readonly port: Port, private readonly kind: Kind<M>) {}

  has(chat: string): boolean {
    return this.chats.has(chat);
  }

  async send(chat: string | null, message: M, deliver: (turn: Turn) => Promise<void>): Promise<void> {
    const { port, kind } = this;
    const id = kind.id();
    const held = new Set<string>();
    const holds = (name: string) => {
      if (held.has(name)) return;
      held.add(name);
      this.chats.set(name, (this.chats.get(name) ?? 0) + 1);
    };
    if (chat !== null) holds(chat);
    const queued: QueuedMessage = { id, chat, ...kind.pack(message) };
    let taken = false;
    let failed: { error: unknown } | null = null;
    if (this.pending.length) await this.reconcile();
    try {
      const turn = port.put(queued);
      // The words are there at once; the bytes of its files follow. Without them another window says which file is missing.
      if (queued.files.length) void kind.packed(message).then((files) => port.files(id, files)).catch(() => undefined);
      const answered = await turn;
      taken = answered !== null && answered !== undefined;
      const running = answered?.turn ?? null;
      await deliver({ id, running, joins: (joined) => { holds(joined); void port.join(id, joined).catch(() => undefined); } });
    } catch (error) {
      failed = { error };
    }
    try {
      // One that the main process did not take is only here.
      if (!taken) {
        if (failed) kind.giveBack([{ message, error: failed.error }]);
        return;
      }
      if (failed) this.mine.set(id, message);
      const outcome = failed ? { error: kind.reason(failed.error) } : {};
      let back: ReturnedMessage[] | null = null;
      await this.finish(async (later) => {
        const settled = await port.settle(id, outcome);
        if (!settled) throw new Error("the app's queue did not answer");
        if (settled.unsure) kind.unsure(message);
        // Without an answer to this the app keeps them, for the window's next page.
        if (later) await this.offerAll(settled.back).catch(() => undefined);
        else back = settled.back;
      });
      if (back) await this.back(back).catch(() => undefined);
    } finally {
      for (const name of held) {
        const left = this.chats.get(name)! - 1;
        if (left) this.chats.set(name, left);
        else this.chats.delete(name);
      }
    }
  }

  /** Settles anything still owed to the main process when it can be reached again. */
  reconcile(): Promise<void> {
    return this.pending.length ? this.back([]).catch(() => undefined) : Promise.resolve();
  }

  /** Takes what came back for this window since. */
  async take(): Promise<void> {
    await this.reconcile();
    await this.back(await this.port.take() ?? []);
  }

  /** One after the other, so that nothing comes back while what was put back before may still have to go. */
  private back(offered: ReturnedMessage[]): Promise<void> {
    const done = this.before.then(async () => {
      try {
        for (let left = this.pending.length; left > 0; left--) {
          await this.pending[0]();
          this.pending.shift();
        }
      } catch (error) {
        if (offered.length) this.pending.push(() => this.offerAll(offered));
        throw error;
      }
      await this.offerAll(offered);
    });
    this.before = done.catch(() => undefined);
    return done;
  }

  private async offerAll(offered: ReturnedMessage[]): Promise<void> {
    // A chat's messages stay or go together: they have one composer.
    const chats = new Map<string | null, ReturnedMessage[]>();
    for (const one of offered) chats.set(one.chat, [...(chats.get(one.chat) ?? []), one]);
    const failed: unknown[] = [];
    for (const messages of chats.values()) await this.restore(messages).catch((error) => failed.push(error));
    if (failed.length) throw failed[0];
  }

  /**
   * The app keeps them until they are here. By now the composer may be in another window, or this may be the page before: it says which
   * are still this page's, and nothing is waited for between its answer and `putBack`. It says so again at the end: what went with the
   * composer in between goes from here. When this page cannot put them back, the app offers them anew.
   */
  private async restore(offered: ReturnedMessage[]): Promise<void> {
    const { port, kind } = this;
    const [{ page }] = offered;
    const asked = offered.map(({ id }) => id);
    let ids: string[];
    let end: (stays: boolean) => void;
    try {
      ids = await port.restore(asked, page, false) ?? [];
      const returned = offered.filter(({ id }) => ids.includes(id));
      if (!returned.length) return;
      end = kind.putBack(returned.map((one) => ({ message: this.mine.get(one.id) ?? kind.unpack(one), error: kind.error(one.error) })));
    } catch (error) {
      await this.finish(async () => {
        if (!await port.restore(asked, page, null)) throw new Error("the app's queue did not answer");
      });
      throw error;
    }
    await this.finish(async () => {
      const kept = await port.restore(ids, page, true);
      if (!kept) throw new Error("the app's queue did not answer");
      const stays = ids.every((id) => kept.includes(id));
      if (stays) for (const id of ids) this.mine.delete(id);
      end(stays);
    });
  }

  /** Asks up to three times now, and keeps the step for the next reconciliation when the app's queue still does not answer. */
  private async finish(step: (later: boolean) => Promise<void>): Promise<void> {
    for (let time = 0; time < 3; time++) {
      try {
        await step(false);
        return;
      } catch { /* the same question again */ }
    }
    this.pending.push(() => step(true));
  }
}
