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

/** Whether nothing else was put in front since it was taken. */
export type Front = () => boolean;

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
  /** Counts every choice of what is in front: a chat opened or left, the other view, a place, its mode. It only goes up. */
  private moves = 0;

  /** `show` puts each new state on screen. */
  constructor(private readonly show: (next: NextChat) => void) {}

  /** Something was put in front by the user. */
  moved(): void {
    this.moves++;
  }

  /**
   * Something is asked for that puts a chat in front once it is answered: a start, a fork, a resume. What was asked for
   * before gives way to it, and it gives way to every later choice: its answer selects the chat only while this holds.
   */
  asks(): Front {
    this.moved();
    return this.watch();
  }

  /** The same for work on what is in front already, which takes nothing's turn. */
  watch(): Front {
    const at = this.moves;
    return () => at === this.moves;
  }

  private put(next: NextChat): void {
    this.current = next;
    this.show(next);
  }

  /** A place that is known at once. */
  choose(place: Partial<Place>): void {
    this.moved();
    this.put({ ...NOWHERE, ...place, turn: ++this.turns, held: null, picked: false, before: null });
  }

  /** Whether `folder` is the project whose permanent worktree is being made: choosing it again is still that choice, not a newer one. */
  isMaking(folder: string): boolean {
    return this.current.held !== null && this.current.checkout && this.current.folder === folder;
  }

  /** A place that is asked for now and known later: until then nothing is sent, and `shown` is what the page says. */
  begin(why: string, shown: Partial<Place> = {}, link = false): Claim {
    const turn = ++this.turns;
    this.moved();
    this.put({ ...NOWHERE, ...shown, turn, held: why, picked: false, before: link ? this.current.before ?? this.current : null });
    return {
      // A mode picked while the place was looked up or made was picked for it.
      resolve: (place) => this.settle(turn, (asked) => ({ ...asked, ...NOWHERE, ...place, held: null, before: null })),
      fail: (reason) => this.settle(turn, (asked) => ({ ...asked, held: `${reason} ${CHOOSE}` })),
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

  /** A link that names no folder: the folder an earlier link named is not for its prompt, so the place before that one counts again. */
  withoutLink(): void {
    this.moved();
    if (this.current.held !== null && this.current.before) this.put(this.current.before);
  }

  /** The named project is left or was removed; its folder stays. */
  leaveProject(): void {
    this.choose({ folder: this.known().folder });
  }

  /** The folder and project as far as they are known: none while the place is held. */
  known(): Place {
    return this.current.held === null ? this.current : NOWHERE;
  }

  /** Local, Worktree or Cloud picked for this place. */
  pick(): void {
    this.moved();
    this.put({ ...this.current, picked: true });
  }
}

/** The mode the next chat starts with: the window's, but Local in a permanent worktree unless another one was picked there. */
export function modeAt(next: NextChat, folder: string, permanent: readonly string[], choice: NewThreadChoice): NewThreadChoice {
  if (next.picked || !(next.checkout || permanent.some((root) => sameOrInside(folder, root)))) return choice;
  return { ...choice, mode: "local", cloudEnvironment: null };
}
