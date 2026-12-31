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
// - says what another primary is and makes it the computer's one primary on the user's yes, through the
//   launcher that keeps the sign-in (desktop/electron/src/primary.ts, `ragon login --primary`), and
//   stops the child, which holds the old one; the password goes to the launcher's stdin;
// - signs out with the child's `account/logout`, else `ragon logout` when no child runs;
// - follows a change made in another window, the desktop app or a terminal (desktop/electron/src/signin-follow.ts):
//   the editor runs one child per window (§3.1), and a child keeps the credential it started with.
// The vendor's sign-in stays refused: `account/login/start` is not on the policy, so the panel's
// protocol filter refuses it, and the panel cannot send `account/ragon/signIn` itself either.
// No editor API here, so this tests on its own.

import { accountState, runRagon, signOut, type AccountState, type Run } from "../../../desktop/electron/src/account";
import { codexHome } from "../../../desktop/electron/src/bridge";
import { primaryMessage, runWithInput, type PrimaryAnswer, type PrimaryLook, type RunWithInput } from "../../../desktop/electron/src/primary";
import { AUTH_FILE, AUTH_SETTLE_MS, pinFolder, SignInFollower, watchAbove, watchFolder, type Watch } from "../../../desktop/electron/src/signin-follow";
import { signIn, type Requester, type SignInResult } from "../../../desktop/shared/login";
import { stringsFor } from "./strings";
import { POLICY, PolicyFilter, refusal, type Refusal } from "./policy";

export type { AccountState, SignInResult, Watch };
export { AUTH_FILE, AUTH_SETTLE_MS, pinFolder, watchAbove, watchFolder };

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
  /** Runs `ragon` with a form on its standard input; a test hands in a stand-in. */
  runWithInput?: RunWithInput;
  /** The environment `ragon` runs in; the extension host's own by default. */
  env?: NodeJS.ProcessEnv;
  /** Stops the panel's child: the panel starts another, which signs in at the primary the user just chose. */
  stopServer?(): void;
  /** Tells the panel to read its account state again (as `account/updated` does); after a change made elsewhere. */
  refresh?(): void;
  /** Tells the panel to start a child again: the last one was stopped for a sign-in made elsewhere. */
  restart?(): void;
}

/** What the panel gets back: the state, a sign-in's result, a sign-out's result, or a refusal. */
export type AccountAnswer = AccountState | SignInResult | PrimaryLook | PrimaryAnswer | { ok: boolean; message: string | null } | Refusal;

/** Whether a panel message belongs to the account gate rather than the protocol (`desktopAccount` names it). */
export function isAccountMessage(message: unknown): boolean {
  if (typeof message !== "object" || message === null || Array.isArray(message)) return false;
  const type = (message as Record<string, unknown>).type;
  return typeof type === "string" && POLICY.desktopAccount.has(type);
}

/** The host's side of the panel's account gate, for one window. */
export class AccountGate {
  private readonly follower: SignInFollower;

  constructor(
    private readonly host: AccountHost,
    private readonly filter: PolicyFilter = new PolicyFilter(),
  ) {
    this.follower = new SignInFollower({
      server: host.server,
      home: () => codexHome(host.env ?? process.env),
      load: () => {
        const ragon = host.ragon();
        return ragon ? accountState(ragon, host.locale(), host.run ?? runRagon, host.env ?? process.env) : null;
      },
      stopServer: () => host.stopServer?.(),
      restart: () => host.restart?.(),
      refresh: () => host.refresh?.(),
    });
  }

  /** Watches `home` for a change of the sign-in made elsewhere; the handle stops it. */
  watchAuth(home: string | null = codexHome(this.host.env ?? process.env), watch: Watch = watchFolder, settleMs: number = AUTH_SETTLE_MS): { close(): void } {
    return this.follower.watch(home, watch, settleMs);
  }

  /** The stored sign-in may have changed: reads it and follows. Never rejects. */
  authChanged(): Promise<void> {
    return this.follower.changed();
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
          return await this.follower.read(accountState(ragon, this.host.locale(), run, env));
        }
        case "account/signIn": {
          // The policy has checked all three fields: the mode is one it lists, the name and the password are strings.
          return await this.follower.own(
            () => signIn(this.host.server, accepted.mode as "signIn" | "create", accepted.username as string, accepted.password as string),
            (result) => (result.ok ? { user: result.username } : null),
          );
        }
        case "account/replacePassword":
          return await this.follower.own(
            () => signIn(this.host.server, "signIn", accepted.username as string, accepted.password as string, accepted.newPassword as string),
            (result) => (result.ok ? { user: result.username } : null),
          );
        case "account/lookPrimary":
          return await primaryMessage({ ...accepted, type: accepted.type }, this.host.ragon(), this.host.locale(), this.host.runWithInput ?? runWithInput, env);
        case "account/usePrimary":
        case "account/signInAt":
        case "account/replacePasswordAt": {
          const taking = { ...accepted, type: accepted.type };
          return await this.follower.own(async () => {
            const answer = await primaryMessage(taking, this.host.ragon(), this.host.locale(), this.host.runWithInput ?? runWithInput, env);
            if ("ok" in answer && answer.ok) this.host.stopServer?.();
            return answer;
          }, (answer) => ("ok" in answer && answer.ok ? "taken" : null));
        }
        case "account/signOut":
          return await this.follower.own(() => signOut(this.host.server, this.host.ragon(), run, env), (result) => (result.ok ? "taken" : "unknown"));
        default:
          // A message desktopAccount names but this gate does not answer: refused, as an unknown one is.
          throw new Error(stringsFor(this.host.locale()).unsupportedMessage.replace("{type}", () => String(accepted.type)));
      }
    } catch (error) {
      return refusal(error);
    }
  }
}
