// Where the next new chat of Work goes (tracker #3795, #3874). One state for the whole window: every way to a place (a folder's
// header, a named project, a link, a permanent worktree, a standalone chat, ...) sets it in the moment it is asked for, and Send
// reads nothing else. A place that needs an answer first is held until the answer comes; the answer to an older choice changes nothing.
import { sameOrInside } from "./ask";
import type { NewThreadChoice } from "./WorktreeControls";

export interface Place {
  /** The folder; "" for none, and then the message runs as a chat with no workspace. */
  folder: string;
  /** The named project, by id. Its own first folder goes before `folder`. */
  project: string | null;
  /** The folder is a checkout of its own (a permanent worktree): the chat works in it, not in a second one or the cloud. */
  checkout: boolean;
}

export interface NextChat extends Place {
  /** The choice this is, counted: an answer that belongs to another one is too late. */
  readonly turn: number;
  /** Why nothing is sent yet: the place is still looked up or made, or it could not be had. Null once it is known. */
  readonly held: string | null;
  /** Local, Worktree or Cloud was picked after this place was chosen. */
  readonly picked: boolean;
  /** For a link's folder: the place it is to replace, which a later link that names no folder goes back to. */
  readonly before: NextChat | null;
}

/** An answer still to come. Each call says whether it still counted; after a newer choice it changes nothing. */
export interface Claim {
  resolve(place: Partial<Place>): boolean;
  fail(why: string): boolean;
}

/** What a window's choices are counted by: the number given out last, and the one of the newest choice that counts. */
interface Order {
  given: number;
  newest: number;
}

/**
 * The right to change what is in front: the chat, the view, the place of the next chat, its mode. Whatever changes one of them
 * asks for it as an argument, and only `Destination` gives one out, in the moment the user asks: before anything is waited for.
 * Whoever waits hands on the one it has (selection.test.ts refuses one that is taken after an answer). It lapses with every
 * newer choice, while the changes made with it, however many, leave it standing (#3795, #3874).
 */
class Selection {
  constructor(private readonly order: Order, private readonly number: number) {}

  /** Whether nothing newer was chosen since. */
  holds(): boolean {
    return this.order.newest <= this.number;
  }

  /** Makes this the choice that counts. False when a newer one does: then nothing may be changed. */
  take(): boolean {
    if (!this.holds()) return false;
    this.order.newest = this.number;
    return true;
  }
}
export type Front = Selection;

const NOWHERE: Place = { folder: "", project: null, checkout: false };
const CHOOSE = "Choose a folder or a project for this chat first.";

/** Before anything was chosen: the window waits for the folder it was opened for. */
export const AT_START: NextChat = {
  ...NOWHERE, turn: 0, picked: false, before: null,
  held: "The folder this window was opened for is still being looked up. Your message is kept: send it again in a moment.",
};

export class Destination {
  current: NextChat = AT_START;
  private turns = 0;
  /** Every choice of what is in front: a chat opened or left, the other view, a place, its mode. */
  private readonly order: Order = { given: 0, newest: 0 };

  /** `show` puts each new state on screen. */
  constructor(private readonly show: (next: NextChat) => void) {}

  /**
   * The user chooses something, now or with an answer still to come: a click, a start, a fork, a link. What was asked for
   * before gives way to it, and it gives way to every later choice.
   */
  asks(): Front {
    const front = this.watch();
    front.take();
    return front;
  }

  /**
   * The same for something that may come to nothing (a folder picker, which can be closed again) or that works on what is in
   * front already (an undo): it counts from now on, but takes nothing's turn before it changes something.
   */
  watch(): Front {
    return new Selection(this.order, ++this.order.given);
  }

  /** For a window of one chat only (a pop-out): that chat, which nothing chosen meanwhile replaces. */
  onlyChat(): Front {
    return new Selection({ given: 0, newest: 0 }, 0);
  }

  private put(next: NextChat): void {
    this.current = next;
    this.show(next);
  }

  /** A place that is known at once. */
  choose(front: Front, place: Partial<Place>): void {
    if (front.take()) this.place(place);
  }

  /** A place that was asked for as choice `turn`, for the next new chat: what is in front by now stays there. */
  chooseBehind(turn: number, place: Partial<Place>): void {
    if (this.current.turn === turn) this.place(place);
  }

  private place(place: Partial<Place>): void {
    this.put({ ...NOWHERE, ...place, turn: ++this.turns, held: null, picked: false, before: null });
  }

  /** Whether `folder` is the project whose permanent worktree is being made: choosing it again is still that choice, not a newer one. */
  isMaking(folder: string): boolean {
    return this.current.held !== null && this.current.checkout && this.current.folder === folder;
  }

  /** A place that is asked for now and known later: until then nothing is sent, and `shown` is what the page says. */
  begin(front: Front, why: string, shown: Partial<Place> = {}, link = false): Claim {
    const turn = ++this.turns;
    if (!front.take()) return { resolve: () => false, fail: () => false };
    this.put({ ...NOWHERE, ...shown, turn, held: why, picked: false, before: link ? this.current.before ?? this.current : null });
    return {
      // A mode picked while the place was looked up or made was picked for it.
      resolve: (place) => this.settle(turn, (asked) => ({ ...asked, ...NOWHERE, ...place, held: null, before: null })),
      fail: (reason) => this.settle(turn, (asked) => ({ ...asked, held: `${reason} ${CHOOSE}` })),
    };
  }

  /** A place that may be chosen or not, and is known only when it is (a folder picker): until then the one before it stays, and is sent to. */
  offer(front: Front): Claim {
    return {
      resolve: (place) => {
        if (!front.take()) return false;
        this.place(place);
        return true;
      },
      fail: () => false,
    };
  }

  /** Puts the answer to choice `turn` in: on screen while that choice counts, or behind the link that may still give way to it. */
  private settle(turn: number, answered: (asked: NextChat) => NextChat): boolean {
    const { current } = this;
    if (current.turn === turn && current.held !== null) {
      this.put(answered(current));
      return true;
    }
    const { before } = current;
    if (before?.turn === turn && before.held !== null) this.put({ ...current, before: answered(before) });
    return false;
  }

  /** The folder the window was opened for, or why it is not known. It gives way to every choice made meanwhile. */
  launched(answer: { folder: string } | { failed: string }): void {
    this.settle(AT_START.turn, (start) => ("folder" in answer ? { ...start, folder: answer.folder, held: null } : { ...start, held: `${answer.failed} ${CHOOSE}` }));
  }

  /** The editor's active file moved: a chat still in the folder the window was opened for goes to that file's folder (#6076). */
  relaunch(folder: string): void {
    if (this.current.turn === AT_START.turn && this.current.held === null && this.current.folder !== folder) this.put({ ...this.current, folder });
  }

  /** A link that names no folder: the folder an earlier link named is not for its prompt, so the place before that one counts again. */
  withoutLink(front: Front): void {
    if (front.take() && this.current.held !== null && this.current.before) this.put(this.current.before);
  }

  /** The named project is left or was removed; its folder stays. */
  leaveProject(front: Front): void {
    this.choose(front, { folder: this.known().folder });
  }

  /** The folder and project as far as they are known: none while the place is held. */
  known(): Place {
    return this.current.held === null ? this.current : NOWHERE;
  }

  /** Local, Worktree or Cloud picked for this place. */
  pick(front: Front): void {
    if (front.take()) this.put({ ...this.current, picked: true });
  }
}

/** The mode the next chat starts with: the window's, but Local in a permanent worktree unless another one was picked there. */
export function modeAt(next: NextChat, folder: string, permanent: readonly string[], choice: NewThreadChoice): NewThreadChoice {
  if (next.picked || !(next.checkout || permanent.some((root) => sameOrInside(folder, root)))) return choice;
  return { ...choice, mode: "local", cloudEnvironment: null };
}
