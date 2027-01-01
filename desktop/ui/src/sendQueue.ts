// The one queue of each chat for what is sent to it (tracker #6311). A message has left the composer when it gets here, and stays
// here until the server has answered: the next one of its chat goes out only then. Messages that were not sent come back together
// when the chat's queue is empty, in the order they were typed. No React here; App.tsx says how one is sent and where it comes back to.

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

export class SendQueue<M> {
  private readonly lanes = new Map<string, Lane<M>>();

  /** `giveBack` is the only way back for messages that were not sent. */
  constructor(private readonly giveBack: (refused: Refused<M>[]) => void) {}

  /** Whether something sent to this chat is not answered yet. */
  has(chat: string): boolean {
    return this.lanes.has(chat);
  }

  /**
   * Sends `message` after everything sent to `chat` before it; `chat` is null for one that starts a chat. `deliver` resolves with
   * the server's answer and throws when the message was not sent; it calls `joins` once the new chat is there, so that what is sent
   * to that chat waits too. Resolves when the message is settled.
   */
  send(chat: string | null, message: M, deliver: (joins: (chat: string) => void) => Promise<void>): Promise<void> {
    const lane: Lane<M> = (chat !== null && this.lanes.get(chat)) || { held: 0, last: null, refused: [] };
    const joins = (joined: string) => { if (!this.lanes.has(joined)) this.lanes.set(joined, lane); };
    if (chat !== null) joins(chat);
    const ahead = lane.last;
    lane.held++;
    const settle = async () => {
      try {
        if (ahead) await ahead;
        await deliver(joins);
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
