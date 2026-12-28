// The window's `account/*` messages, routed to what answers them. main.ts's `handle` sends every
// `account/` message here (it was four cases of its switch, which no test could reach), so a test
// runs the router with the real modules behind it. No Electron here.

import type { Requester, SignInMode, SignInResult } from "../../shared/login";
import { POLICY, vetDesktopAccount } from "../../shared/policy";
import type { AdminSignInResult, AdminState } from "./admin-connection";
import { accountState, signOut, type AccountState } from "./account";
import type { CompanyLogin, CompanyStart } from "./company-login";
import type { ForView } from "./api";
import { noRagon } from "./bridge";
import { SignInFollower } from "./signin-follow";
import { isPrimaryMessage, primaryMessage, type PrimaryAnswer, type PrimaryLook } from "./primary";

export interface AccountIpc {
  server: Requester;
  /** The bundled or installed ragon, or null. */
  ragon: () => string | null;
  locale: () => string;
  session: { signIn(server: Requester, mode: SignInMode, username: string, password: string, newPassword?: string): Promise<SignInResult>; state(): Promise<AdminState>; adminSignIn(password: string, binding: string): Promise<AdminSignInResult>; clear(): void };
  companyLogin: CompanyLogin;
  /** Stops the agent's server: it holds the certificate it started with, so the window starts another. */
  stopServer: () => void | Promise<void>;
  /** Follows a change of the sign-in made in a terminal or an editor; what this window does itself is told to it. */
  follower: SignInFollower;
}

/** The router's parts with the follower of the sign-in that a terminal and the editor share; `deliver` reaches every window. */
export function followedAccount(parts: Omit<AccountIpc, "follower">, home: () => string | null, deliver: (message: ForView) => void): AccountIpc {
  const { server, session, companyLogin } = parts;
  const follower = new SignInFollower({
    server, home,
    load: () => {
      const ragon = parts.ragon();
      return ragon ? accountState(ragon, parts.locale()) : null;
    },
    ended: async () => {
      session.clear();
      await companyLogin.cancel(server);
    },
    stopServer: parts.stopServer,
    restart: () => deliver({ channel: "work://restart", payload: null }),
    refresh: () => deliver({ channel: "work://message", payload: { method: "account/updated", params: {} } }),
    signingIn: () => companyLogin.waiting,
  });
  return { ...parts, follower };
}

/** The server ended a company sign-in on its own: this process forgets it, and a sign-in that worked is this app's own. */
export function companyEnded(ipc: AccountIpc, params: { loginId?: unknown; success?: unknown } | undefined): void {
  if (typeof params?.loginId !== "string") return;
  ipc.companyLogin.finished(params.loginId);
  if (params.success === true) ipc.follower.leave("taken");
}

export type AccountMessage = { type: string; [field: string]: unknown };

export async function accountMessage(message: AccountMessage, ipc: AccountIpc): Promise<AccountState | SignInResult | CompanyStart | AdminSignInResult | AdminState | PrimaryLook | PrimaryAnswer | { ok: boolean; message?: string | null }> {
  // The account messages carry a password: the shared policy names their every field (desktopAccount).
  if (POLICY.desktopAccount.has(message.type)) vetDesktopAccount(message);
  if (message.type === "account/lookPrimary") return primaryMessage(message, ipc.ragon(), ipc.locale());
  if (isPrimaryMessage(message.type)) {
    return ipc.follower.own(async () => {
      const answer = await primaryMessage(message, ipc.ragon(), ipc.locale());
      if ("ok" in answer && answer.ok) {
        // Admin's grant, a waiting company sign-in and the server all belong to the sign-in that is gone.
        ipc.session.clear();
        await ipc.companyLogin.cancel(ipc.server);
        await ipc.stopServer();
      }
      return answer;
    }, (answer) => ("ok" in answer && answer.ok ? "taken" : null));
  }
  const signedIn = (result: SignInResult) => (result.ok ? { user: result.username } : null);
  switch (message.type) {
    case "account/state": {
      const ragon = ipc.ragon();
      if (!ragon) throw new Error(noRagon());
      ipc.follower.arm();
      return ipc.follower.read(accountState(ragon, ipc.locale()));
    }
    case "account/signIn":
      return ipc.follower.own(() => ipc.session.signIn(ipc.server, message.mode as SignInMode, message.username as string, message.password as string), signedIn);
    case "account/replacePassword":
      return ipc.follower.own(() => ipc.session.signIn(ipc.server, "signIn", message.username as string, message.password as string, message.newPassword as string), signedIn);
    // Admin's own grant after a restart or a sign-in in the terminal: what it wants, and the password for just that.
    case "account/adminState":
      return ipc.session.state();
    case "account/adminSignIn":
      return ipc.session.adminSignIn(message.password as string, message.binding as string);
    case "account/companyStart":
      return ipc.companyLogin.start(ipc.server);
    case "account/companyCancel":
      await ipc.companyLogin.cancel(ipc.server);
      return { ok: true };
    case "account/signOut":
      return ipc.follower.own(async () => {
        ipc.session.clear();
        await ipc.companyLogin.cancel(ipc.server);
        return signOut(ipc.server, ipc.ragon());
      }, (result) => (result.ok ? "taken" : "unknown"));
    default:
      throw new Error(`unknown account message ${message.type}`);
  }
}
