// The composer's drafts, one per thread (and one per view for a thread not started yet): text typed
// in one thread showed up in every other, and a new thread's composer could come up holding the
// first message of the thread it had just started (a Mac test). And whose they are: one account's, or one incognito question's (#3795).

/** The draft's key: the thread's id, or the view's own key before a thread exists; and whose it is (`Keeping`). */
export function draftKeyOf(view: string, threadId: string | null, tenure = FIRST): string {
  return `${tenure}/${threadId ? `thread:${threadId}` : `new:${view}`}`;
}

/** The key of a message that was not sent and has no chat (#3795): its own, so that no other place's composer shows it. */
export const unsentKeyOf = (id: number, tenure = FIRST): string => `${tenure}/unsent:${id}`;

/** The first tenure of a window: whoever wrote before an account was known. */
const FIRST = 1;

/** Whether something kept is for who is in front of the window now, for an account that is signed out, or for nobody any more. */
export type Whose = "here" | "away" | "gone";

/**
 * Whose the words and files are that a window keeps (#3795). Each belongs to one tenure: the time one account has the window,
 * which goes on when the same account signs in again; the time while nobody is signed in is a tenure of its own. What belongs to
 * an incognito question ends with it. `whose` is the one answer: what is shown, written, recalled or sent asks it, also when an
 * answer comes late. No React here; App.tsx draws again when `now` changes.
 */
export class Keeping {
  /** The tenure of now. */
  now = FIRST;
  /** Whether it is known who is signed in. While it is not, nothing kept is taken up again. */
  sure = true;
  /** The last account known, and its tenure. */
  private name: string | null = null;
  private own = FIRST;
  private count = FIRST;
  /** Whether the last read could not tell, and whether the first account may still take over what was written before it. */
  private unread = false;
  private first = true;
  private readonly left = new Set<string>();
  private change: { done: Promise<void>; end: () => void } | null = null;

  /** Somebody signs in or out now: until the account is read again, what is on its way waits (`settled`). */
  changing(): void {
    this.sure = false;
    if (this.unread) this.first = false;
    if (this.change) return;
    let end = () => {};
    const done = new Promise<void>((resolve) => { end = resolve; });
    this.change = { done, end };
  }

  /** Answers when no change is under way. */
  async settled(): Promise<void> {
    while (this.change) await this.change.done;
  }

  /** What the account was read as: its key (account.ts `accountKey`), "" when nobody is signed in, null when that cannot be told. */
  read(key: string | null): void {
    const changed = this.change !== null;
    this.unread = key === null;
    if (key) {
      if (this.name === null && this.first) this.name = key;
      else if (key !== this.name) {
        this.name = key;
        this.own = ++this.count;
      }
      this.now = this.own;
    } else if (this.name !== null && this.now === this.own && (key === "" || changed)) this.now = ++this.count;
    // A window that never knew an account has nobody to mistake for another.
    this.sure = key !== null || this.name === null;
    this.change?.end();
    this.change = null;
  }

  /** The incognito question `threadId` was left: it is deleted, and what was kept for it goes with it. */
  leave(threadId: string): void {
    this.left.add(threadId);
  }

  whose(tenure: number, threadId: string | null = null): Whose {
    if (threadId !== null && this.left.has(threadId)) return "gone";
    return tenure === this.now ? "here" : tenure === this.own ? "away" : "gone";
  }

  /** The same for a draft, by its key. */
  whoseKey(key: string): Whose {
    const [, tenure, threadId] = /^(\d+)\/(?:thread:(.*))?/s.exec(key)!;
    return this.whose(Number(tenure), threadId ?? null);
  }
}

/** `all` with `key`'s draft set to `value` (an empty draft is dropped); the same object when nothing changes. */
export function withDraft(all: Record<string, string>, key: string, value: string | ((current: string) => string)): Record<string, string> {
  const current = all[key] ?? "";
  const next = typeof value === "function" ? value(current) : value;
  if (next === current) return all;
  const copy = { ...all };
  if (next) copy[key] = next;
  else delete copy[key];
  return copy;
}
