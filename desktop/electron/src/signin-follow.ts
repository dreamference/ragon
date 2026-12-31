// Follows the computer's one sign-in (specs/DREAMFERENCE_AUTH.md §8.3) for a host whose agent's server
// keeps the credential it started with: the desktop app's main process and each editor window. A
// terminal, the app and the editor share `$CODEX_HOME/auth.json` (the credential) and `primary.json`
// (whose it is), so a change made in one of them has to reach the servers of the others.
// - The credential is gone: the server is told `account/logout`, which drops the cached one.
// - Another primary, person or key took its place, or someone signed in where nobody was: the server is
//   stopped and the window starts another, as only a new one reads the files again.
// - A renewed token changes nothing.
// What this host does itself (`own`) is not followed: it tells its own server.
// No Electron and no editor here, so this tests on its own.

import fs from "node:fs";
import path from "node:path";
import type { Requester } from "../../shared/login";
import type { AccountState } from "./account";

/**
 * Watches a folder: `listener` gets the name of the entry that changed (null when the platform does not say);
 * `lost` is called when the watch broke and says nothing more. Throws when no watch is to be had.
 */
export type Watch = (folder: string, listener: (name: string | null) => void, lost?: () => void) => { close(): void };

/** The stored credential, and the record of the primary it is for. */
export const AUTH_FILE = "auth.json";
export const PRIMARY_FILE = "primary.json";

/** Writing them is several events (a lock, a temporary file, a rename, the other file); they are read as one. */
export const AUTH_SETTLE_MS = 250;

/**
 * A folder held open from the moment it is watched. Stat alone does not tell it from one made in its place: ext4
 * can give the new folder the old inode and time of birth, but not while the old one is open, and an open
 * folder that was removed has no link left. Windows holds nothing: its file ids are not given out again.
 */
export function pinFolder(folder: string): { stat: fs.BigIntStats | null; gone(): boolean; close(): void } {
  let fd: number | null = null;
  let stat: fs.BigIntStats | null = null;
  try {
    if (process.platform !== "win32") fd = fs.openSync(folder, "r");
    stat = fd === null ? fs.statSync(folder, { bigint: true }) : fs.fstatSync(fd, { bigint: true });
  } catch {
    // Not to be opened or read: the caller's own look at the folder is all there is.
  }
  return {
    stat,
    gone: () => fd !== null && fs.fstatSync(fd, { bigint: true }).nlink === 0n,
    close: () => {
      if (fd !== null) fs.closeSync(fd);
      fd = null;
    },
  };
}

/**
 * Calls `changed` when something happens to `folder` itself, as the folder above it tells it: a watch on a folder
 * that was removed says nothing more. Null when no watch is to be had.
 */
export function watchAbove(folder: string, changed: () => void, lost: () => void, watch: Watch = watchFolder): { close(): void } | null {
  const own = path.basename(folder);
  try {
    return watch(path.dirname(folder), (name) => {
      if (name === null || path.basename(name) === own) changed();
    }, lost);
  } catch {
    return null;
  }
}

/** The folder, not the files: each is replaced by a rename, which ends a watch on the file itself. */
export const watchFolder: Watch = (folder, listener, lost) => {
  const watcher = fs.watch(folder, { persistent: false }, (_event, name) => listener(name === null ? null : String(name)));
  watcher.on("error", () => {
    watcher.close();
    lost?.();
  });
  return watcher;
};

export interface FollowHost {
  /** The agent's server; a request rejects when none runs. */
  server: Requester;
  /** `$CODEX_HOME`, or null when it is unknown. */
  home(): string | null;
  /** Reads the state again; null when it cannot be asked (no ragon). */
  load(): Promise<AccountState> | null;
  /** Stops the server; settles once its windows know. */
  stopServer?(): void | Promise<void>;
  /** The server was stopped for another sign-in: the windows start one again. */
  restart?(): void;
  /** What else this host keeps of the sign-in that is gone. */
  ended?(): void | Promise<void>;
  /** The windows read their account state again. */
  refresh?(): void;
  /** A sign-in that the server finishes by itself is under way: the change it makes is this host's own. */
  signingIn?(): boolean;
}

/** What was last known of the stored sign-in: whether it holds a credential, which one, and for which cluster. */
interface Known {
  signedIn: boolean;
  user: string | null;
  apiKey?: string;
  /** The short fingerprint of the primary's authority, when the launcher names it. */
  cluster?: string;
}

/** What an own action left behind: who is signed in, nothing that is known, or a change the next reading takes as it is. */
export type After = { user: string } | "unknown" | "taken";

/** Whether `folder` is still the one that was pinned. */
function sameFolder(pin: ReturnType<typeof pinFolder>, folder: string): boolean {
  try {
    const now = fs.statSync(folder, { bigint: true });
    return !pin.gone() && (!pin.stat || (now.dev === pin.stat.dev && now.ino === pin.stat.ino && now.birthtimeNs === pin.stat.birthtimeNs));
  } catch {
    return false;
  }
}

export class SignInFollower {
  /** Null when not known: before the first reading, and after an own action that failed half-way. */
  private known: Known | null = null;
  /** The next reading is where following starts: this host made the change itself. */
  private taken = false;
  private acting = 0;
  /** Readings are numbered by their start; one that began before `settled` tells of an older state. */
  private clock = 0;
  private settled = 0;
  private checking: Promise<void> | null = null;
  private again = false;
  private armed: { home: string; pin: ReturnType<typeof pinFolder>; handle: { close(): void } } | null = null;
  private above: { home: string; handle: { close(): void } } | null = null;
  /** A watched folder went away: what was written since is to be read when one is watched again. */
  private unseen = false;

  constructor(private readonly host: FollowHost) {}

  /** Watches the host's home folder once it exists, and again when another has taken its place. */
  arm(): void {
    const home = this.host.home();
    if (!home) return;
    if (this.above?.home !== home) {
      this.above?.handle.close();
      const handle = watchAbove(home, () => this.arm(), () => (this.above = null));
      this.above = handle && { home, handle };
    }
    const armed = this.armed;
    if (armed && armed.home === home && sameFolder(armed.pin, home)) return;
    if (armed) {
      armed.handle.close();
      armed.pin.close();
      this.armed = null;
      this.unseen = true;
    }
    if (!fs.existsSync(home)) return;
    this.armed = { home, pin: pinFolder(home), handle: this.watch(home) };
    if (this.unseen) {
      this.unseen = false;
      void this.changed();
    }
  }

  /** Watches `home`; a folder that cannot be watched gives a handle that does nothing. */
  watch(home: string | null, watch: Watch = watchFolder, settleMs: number = AUTH_SETTLE_MS): { close(): void } {
    if (!home) return { close() {} };
    let timer: ReturnType<typeof setTimeout> | null = null;
    let watcher: { close(): void };
    try {
      watcher = watch(home, (name) => {
        if (name !== null && ![AUTH_FILE, PRIMARY_FILE].includes(path.basename(name))) return;
        if (timer) clearTimeout(timer);
        timer = setTimeout(() => {
          timer = null;
          void this.changed();
        }, settleMs);
      });
    } catch {
      return { close() {} };
    }
    return {
      close: () => {
        if (timer) clearTimeout(timer);
        watcher.close();
      },
    };
  }

  /** The files changed: reads the state once more (one reading at a time; a change during it means one more). Never rejects. */
  changed(): Promise<void> {
    if (this.checking) {
      this.again = true;
      return this.checking;
    }
    this.checking = (async () => {
      await Promise.resolve(); // So that `checking` is set before a host that throws at once clears it.
      try {
        do {
          this.again = false;
          const loading = this.host.load();
          if (loading) await this.follow(loading, true);
        } while (this.again);
      } catch {
        // The state could not be read, or a part of the host threw (a window already gone): the next change checks again.
      } finally {
        this.checking = null;
      }
    })();
    return this.checking;
  }

  /** A window's own reading, which is followed too: whichever reading sees a change first acts on it. */
  read(loading: Promise<AccountState>): Promise<AccountState> {
    return this.follow(loading, false);
  }

  /** Runs this host's own sign-in, sign-out or change of primary; `after` says what it left (null: nothing changed). */
  async own<T>(action: () => Promise<T>, after: (result: T) => After | null): Promise<T> {
    this.acting += 1;
    let left: After | null = "unknown";
    try {
      const result = await action();
      left = after(result);
      return result;
    } finally {
      this.acting -= 1;
      if (left !== null) this.leave(left);
    }
  }

  /** What an own action left; also for one the server finished by itself. */
  leave(after: After): void {
    this.settled = ++this.clock;
    this.taken = after === "taken";
    this.known = typeof after === "string" ? null : { signedIn: true, user: after.user };
  }

  private async follow(loading: Promise<AccountState>, fileChanged: boolean): Promise<AccountState> {
    const started = ++this.clock;
    const state = await loading;
    if (this.acting > 0 || started < this.settled || this.host.signingIn?.()) return state;
    this.settled = started;
    await this.compare(state, fileChanged);
    return state;
  }

  private gone(file: string): boolean {
    const home = this.host.home();
    return home !== null && !fs.existsSync(path.join(home, file));
  }

  /**
   * Compares a reading with the last one and acts on the difference. A first reading counts as a change
   * from signed in only when the files changed: a window that opens has a server that read the same files.
   */
  private async compare(state: AccountState, fileChanged: boolean): Promise<void> {
    const signedIn = state.signedIn || state.apiKey;
    // A primary that does not answer says nothing of the stored sign-in, unless the launcher names one, or none is stored.
    if (state.error !== null && !signedIn && !this.gone(AUTH_FILE)) return;
    const before = this.known;
    const now: Known = { signedIn, user: state.user, apiKey: state.apiKey ? state.apiKeyId ?? "" : undefined, cluster: state.fingerprint };
    if (before?.cluster && !now.cluster && !this.gone(PRIMARY_FILE)) now.cluster = before.cluster;
    this.known = now;
    const fresh = this.taken;
    this.taken = false;
    if (before === null) {
      if (!fileChanged || fresh) return;
      if (!signedIn) await this.logOut();
      this.host.refresh?.();
      return;
    }
    if (before.signedIn && !signedIn && !(before.cluster && now.cluster && before.cluster !== now.cluster)) {
      await this.logOut();
      if (fileChanged) this.host.refresh?.();
      return;
    }
    // A sign-in made here is known before the cluster it is for: that one is learnt, not another. A first
    // primary confirmed elsewhere is a change, as this host's server started without one.
    const elsewhere = before.cluster === undefined ? now.cluster !== undefined && !before.signedIn : before.cluster !== now.cluster;
    const another = signedIn && (!before.signedIn || (before.apiKey === undefined) !== (now.apiKey === undefined)
      || Boolean(before.apiKey && now.apiKey && before.apiKey !== now.apiKey) || Boolean(before.user && now.user && before.user !== now.user));
    if (elsewhere || another) {
      await this.host.ended?.();
      await this.host.stopServer?.();
      this.host.restart?.();
    }
  }

  private async logOut(): Promise<void> {
    await this.host.ended?.();
    // Not signOut(): its `ragon logout` would delete whatever is stored now. With no server running there is
    // no cached credential to drop; the next one reads the files at its start.
    try {
      await this.host.server.request("account/logout", undefined);
    } catch {
      // No server runs.
    }
  }
}
