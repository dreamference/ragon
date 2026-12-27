// The window's `account/*` messages, routed to what answers them. main.ts's `handle` sends every
// `account/` message here (it was four cases of its switch, which no test could reach), so a test
// runs the router with the real modules behind it. No Electron here.

import type { Requester, SignInMode, SignInResult } from "../../shared/login";
import { POLICY, vetDesktopAccount } from "../../shared/policy";
import type { AdminSignInResult, AdminState } from "./admin-connection";
import { accountState, signOut, trustPrimary, type AccountState } from "./account";
import type { CompanyLogin, CompanyStart } from "./company-login";
import { noRagon } from "./bridge";

export interface AccountIpc {
  server: Requester;
  /** The bundled or installed ragon, or null. */
  ragon: () => string | null;
  locale: () => string;
  session: { signIn(server: Requester, mode: SignInMode, username: string, password: string, newPassword?: string): Promise<SignInResult>; state(): Promise<AdminState>; adminSignIn(password: string, binding: string): Promise<AdminSignInResult>; clear(): void };
  companyLogin: CompanyLogin;
  /** Stops the agent's server: it holds the certificate it started with, so the window starts another. */
  stopServer: () => void;
}

export type AccountMessage = { type: string; [field: string]: unknown };

export async function accountMessage(message: AccountMessage, ipc: AccountIpc): Promise<AccountState | SignInResult | CompanyStart | AdminSignInResult | AdminState | { ok: boolean; message?: string | null }> {
  // The account messages carry a password: the shared policy names their every field (desktopAccount).
  if (POLICY.desktopAccount.has(message.type)) vetDesktopAccount(message);
  switch (message.type) {
    case "account/state": {
      const ragon = ipc.ragon();
      if (!ragon) throw new Error(noRagon());
      return accountState(ragon, ipc.locale());
    }
    case "account/signIn":
      return ipc.session.signIn(ipc.server, message.mode as SignInMode, message.username as string, message.password as string);
    case "account/replacePassword":
      return ipc.session.signIn(ipc.server, "signIn", message.username as string, message.password as string, message.newPassword as string);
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
    case "account/trustPrimary": {
      const answer = await trustPrimary(ipc.ragon(), message.certificate as string, ipc.locale());
      if (answer.ok) ipc.stopServer();
      return answer;
    }
    case "account/signOut":
      ipc.session.clear();
      await ipc.companyLogin.cancel(ipc.server);
      return signOut(ipc.server, ipc.ragon());
    default:
      throw new Error(`unknown account message ${message.type}`);
  }
}
