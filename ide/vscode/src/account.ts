// The account gate of the Ragon panel (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §6): the extension
// host answers the panel's `account/*` messages as the desktop app's main process answers its
// window's (desktop/electron/src/main.ts). The panel draws the gate from the state; the host only:
// - holds every message to the fields policy.json's `desktopAccount` names, before anything runs
//   (the shared policy module, through the panel's PolicyFilter);
// - reads the state from a separate `ragon login status --json` run (desktop/electron/src/account.ts),
//   which decides whether the gate shows;
// - signs in or creates the account with the child's `account/ragon/signIn` (desktop/shared/login.ts):
//   the password goes only into that request's body on the child's stdin, never into an argument,
//   a log line or an answer, and the error codes -32001, -32002 and -32003 reach the panel as the
//   server gave them;
// - trusts the primary that replaced the remembered one on the user's yes, through the launcher that
//   keeps the pins (`ragon login --reset-pin`), and stops the child, which holds the old certificate;
// - signs out with the child's `account/logout`, else `ragon logout` when no child runs;
// - follows a sign-out made in another window (or a terminal). The desktop app has one server whose
//   `account/logout` reaches every window; the editor runs one child per window (§3.1), and a child
//   keeps the auth it cached. So each window's gate watches `$CODEX_HOME/auth.json` (`watchAuth`),
//   reads the state again when it changes, and when the stored session has gone it sends its own
//   child `account/logout` (which drops the cached auth and tells the panel `account/updated`) and
//   asks the panel to read its state again. It acts only on that change from signed in to signed
//   out: a token refresh or a switch of the active account also rewrites the file, and a logout
//   then would delete the entry the other window just wrote.
// The vendor's sign-in stays refused: `account/login/start` is not on the policy, so the panel's
// protocol filter refuses it, and the panel cannot send `account/ragon/signIn` itself either.
// No editor API here, so this tests on its own.

import fs from "node:fs";
import path from "node:path";
import { accountState, runRagon, signOut, trustPrimary, type AccountState, type Run } from "../../../desktop/electron/src/account";
import { codexHome } from "../../../desktop/electron/src/bridge";
import { signIn, type Requester, type SignInResult } from "../../../desktop/shared/login";
import { stringsFor } from "./strings";
import { POLICY, PolicyFilter, refusal, type Refusal } from "./policy";

export type { AccountState, SignInResult };

/** What the gate needs of the extension host; every part is handed in, so the gate runs without the editor. */
export interface AccountHost {
  /** The panel's child, for the host's own requests (the child manager's `request`); it rejects when no child runs. */
  server: Requester;
  /** The `ragon` the panel uses (§3.2), or null when none was found. */
  ragon(): string | null;
  /** The editor's display language (`vscode.env.language`), for the state's string table. */
  locale(): string;
  /** Runs `ragon` with arguments only; a test hands in a stand-in. */
  run?: Run;
  /** The environment `ragon` runs in; the extension host's own by default. */
  env?: NodeJS.ProcessEnv;
  /** Stops the panel's child: the panel starts another, which trusts what the user just trusted. */
  stopServer?(): void;
  /** Tells the panel to read its account state again (as `account/updated` does); after a change made elsewhere. */
  refresh?(): void;
}

/**
 * Watches a folder: `listener` gets the name of the entry that changed (null when the platform does not say);
 * `lost` is called when the watch broke and says nothing more. Throws when no watch is to be had.
 */
export type Watch = (folder: string, listener: (name: string | null) => void, lost?: () => void) => { close(): void };

/** The file whose change means another window or a terminal may have signed in or out. */
export const AUTH_FILE = "auth.json";

/** Writing auth.json is several events (a lock, a temporary file, a rename); they are read as one. */
export const AUTH_SETTLE_MS = 250;

/** The folder, not the file: the file is replaced by a rename, which ends a watch on the file itself. */
export const watchFolder: Watch = (folder, listener, lost) => {
  const watcher = fs.watch(folder, { persistent: false }, (_event, name) => listener(name === null ? null : String(name)));
  watcher.on("error", () => {
    watcher.close();
    lost?.();
  });
  return watcher;
};

/** What the gate last knew of the stored sign-in: whether it holds a credential, and whose. */
interface Known {
  signedIn: boolean;
  user: string | null;
}

/** What the panel gets back: the state, a sign-in's result, a sign-out's result, or a refusal. */
export type AccountAnswer = AccountState | SignInResult | { ok: boolean; message: string | null } | Refusal;

/** Whether a panel message belongs to the account gate rather than the protocol (`desktopAccount` names it). */
export function isAccountMessage(message: unknown): boolean {
  if (typeof message !== "object" || message === null || Array.isArray(message)) return false;
  const type = (message as Record<string, unknown>).type;
  return typeof type === "string" && POLICY.desktopAccount.has(type);
}

/** The host's side of the panel's account gate, for one window. */
export class AccountGate {
  /** The stored sign-in as last read, or null when not known (before the first read, after a failed sign-out). */
  private known: Known | null = null;
  /** This window's own sign-out is running: the change it makes to auth.json is not another window's. */
  private signingOut = false;
  /** The check running now, and whether another change came in while it ran. */
  private checking: Promise<void> | null = null;
  private again = false;

  constructor(
    private readonly host: AccountHost,
    private readonly filter: PolicyFilter = new PolicyFilter(),
  ) {}

  /**
   * Watches `<home>/auth.json` for a sign-out made elsewhere (see the top of this file); `home` is
   * `$CODEX_HOME`, else `~/.ragon`. Returns the handle that stops it; a folder that cannot be
   * watched (none yet) gives a handle that does nothing, and the child then reads the file at its start.
   */
  watchAuth(home: string | null = codexHome(this.host.env ?? process.env), watch: Watch = watchFolder, settleMs: number = AUTH_SETTLE_MS): { close(): void } {
    if (!home) return { close() {} };
    let timer: ReturnType<typeof setTimeout> | null = null;
    let watcher: { close(): void };
    try {
      watcher = watch(home, (name) => {
        if (name !== null && path.basename(name) !== AUTH_FILE) return;
        if (timer) clearTimeout(timer);
        timer = setTimeout(() => {
          timer = null;
          void this.authChanged();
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

  /**
   * auth.json changed: reads the state once more (one read at a time; a change during a read means
   * one more). When the stored session has gone since the last read, this window's child is told
   * `account/logout`, and the panel to read its state again. Never throws or rejects.
   */
  authChanged(): Promise<void> {
    if (this.checking) {
      this.again = true;
      return this.checking;
    }
    this.checking = (async () => {
      try {
        do {
          this.again = false;
          await this.checkOnce();
        } while (this.again);
      } catch {
        // A part of the host threw (a panel already gone): the next change checks again.
      } finally {
        this.checking = null;
      }
    })();
    return this.checking;
  }

  private async checkOnce(): Promise<void> {
    const ragon = this.host.ragon();
    if (!ragon) return;
    let state: AccountState;
    try {
      state = await accountState(ragon, this.host.locale(), this.host.run ?? runRagon, this.host.env ?? process.env);
    } catch {
      return;
    }
    if (await this.observe(state, true)) this.host.refresh?.();
  }

  /**
   * Compares a state read, the watch's or the panel's own, with the last one and keeps it. When the
   * stored session has gone in between, this window's child is told `account/logout`: whichever read
   * sees the change first acts on it, so the panel reading its state before the watch's read cannot
   * hide it. Resolves with whether the stored sign-in changed.
   *
   * @param unknownWasSignedIn - Whether a first read (nothing known yet) counts as a change from
   *   signed in: yes for a change of the file; no for the panel's first read when it opens, as its
   *   child started from the same file.
   */
  private async observe(state: AccountState, unknownWasSignedIn: boolean): Promise<boolean> {
    // An unreadable state (the node not reached) says nothing about the stored sign-in; this window's own
    // sign-out makes the change itself and tells its child.
    if (state.error !== null || this.signingOut) return false;
    const before = this.known;
    const now = { signedIn: state.signedIn || state.apiKey, user: state.user };
    this.known = now;
    if (before !== null && before.signedIn === now.signedIn && before.user === now.user) return false;
    if ((before === null ? unknownWasSignedIn : before.signedIn) && !now.signedIn) {
      // Not signOut(): its `ragon logout` fallback would delete whatever entry is active now. With no
      // child running there is no cached auth to drop; the next child reads the file at its start.
      try {
        await this.host.server.request("account/logout", undefined);
      } catch {
        // No child runs.
      }
    }
    return true;
  }

  /** One account message from the panel; never throws, and a refusal names no value the message carried. */
  async handle(message: unknown): Promise<AccountAnswer> {
    const vetted = this.filter.account(message);
    if ("refuse" in vetted) return vetted.refuse;
    const accepted = vetted.accept;
    const run = this.host.run ?? runRagon;
    const env = this.host.env ?? process.env;
    try {
      switch (accepted.type) {
        case "account/state": {
          const ragon = this.host.ragon();
          if (!ragon) throw new Error(stringsFor(this.host.locale()).notInstalled);
          const state = await accountState(ragon, this.host.locale(), run, env);
          await this.observe(state, false);
          return state;
        }
        case "account/signIn": {
          // The policy has checked all three fields: the mode is one it lists, the name and the password are strings.
          const result = await signIn(this.host.server, accepted.mode as "signIn" | "create", accepted.username as string, accepted.password as string);
          if (result.ok) this.known = { signedIn: true, user: result.username };
          return result;
        }
        case "account/trustPrimary": {
          const answer = await trustPrimary(this.host.ragon(), accepted.certificate as string, this.host.locale(), run, env);
          if (answer.ok) this.host.stopServer?.();
          return answer;
        }
        case "account/signOut": {
          this.signingOut = true;
          try {
            const result = await signOut(this.host.server, this.host.ragon(), run, env);
            this.known = result.ok ? { signedIn: false, user: null } : null;
            return result;
          } finally {
            this.signingOut = false;
          }
        }
        default:
          // A message desktopAccount names but this gate does not answer: refused, as an unknown one is.
          throw new Error(stringsFor(this.host.locale()).unsupportedMessage.replace("{type}", () => String(accepted.type)));
      }
    } catch (error) {
      return refusal(error);
    }
  }
}
