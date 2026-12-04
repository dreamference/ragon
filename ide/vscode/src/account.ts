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
// - signs out with the child's `account/logout`, else `ragon logout` when no child runs.
// The vendor's sign-in stays refused: `account/login/start` is not on the policy, so the panel's
// protocol filter refuses it, and the panel cannot send `account/ragon/signIn` itself either.
// No editor API here, so this tests on its own.

import { accountState, runRagon, signOut, type AccountState, type Run } from "../../../desktop/electron/src/account";
import { signIn, type Requester, type SignInResult } from "../../../desktop/shared/login";
import { POLICY, PolicyFilter, refusal, type Refusal } from "./policy";

export type { AccountState, SignInResult };

/** The messages this module can put in front of the user. */
export const TEXT = {
  notInstalled: "Ragon is not installed on this machine",
} as const;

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
  constructor(
    private readonly host: AccountHost,
    private readonly filter: PolicyFilter = new PolicyFilter(),
  ) {}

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
          if (!ragon) throw new Error(TEXT.notInstalled);
          return await accountState(ragon, this.host.locale(), run, env);
        }
        case "account/signIn":
          // The policy has checked all three fields: the mode is one it lists, the name and the password are strings.
          return await signIn(this.host.server, accepted.mode as "signIn" | "create", accepted.username as string, accepted.password as string);
        case "account/signOut":
          return await signOut(this.host.server, this.host.ragon(), run, env);
        default:
          // A message desktopAccount names but this gate does not answer: refused, as an unknown one is.
          throw new Error(`the Ragon panel does not send ${String(accepted.type)}`);
      }
    } catch (error) {
      return refusal(error);
    }
  }
}
