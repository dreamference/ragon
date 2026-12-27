// The desktop window's own account (docs/dev/desktop.md, "Accounts"; specs/DREAMFERENCE_AUTH.md
// §8.3): which of the three faces the window shows (create the first account, sign in, the account
// with sign out), the terminal flow's checks in its order (the name, the passwords twice, then
// "continue without a password?"), and the error codes in the user's words. The words are the
// launcher's string table (ragon-rs/src/auth/strings.rs) that `ragon login status --json` sends in
// the user's language, so the window says what the terminal says, in each language the app ships.
// No React and no bridge here: AccountGate.tsx draws this, account.test.ts tests it.

import { whoIsIn, type AccountState, type AccountView } from "../../shared/account-gate";
export {
  ACCOUNT_UNREAD, SIGN_IN_FIRST, accountConfirmed, accountView, behindTheGate, dismissible, gateShut, isGate,
  type AccountState, type AccountView,
} from "../../shared/account-gate";

/** Where the browser's pages keep the signed-in account's token (admin/transport.ts); every one of them hears when it changes. */
export const ACCOUNT_TOKEN_KEY = "ragon.account.token";

/** And when words are held back because the window may be another account's by now. */
export const OTHER_ACCOUNT = "It cannot be confirmed that this window still belongs to the account this was written for: it was not saved.";

/**
 * Which account the window's words belong to, to be compared after a wait (#4288), or null when that cannot be told: nobody
 * is confirmed, or without the ids. A confirmed model server without accounts can name itself by host.
 */
export function windowOwner(state: AccountState | null): string | null {
  const who = whoIsIn(state);
  if (!state || !who || who.id === null) return null;
  if (state.primaryId?.trim()) return JSON.stringify([who.kind, state.primaryId, who.id]);
  if (who.kind === "no accounts") {
    const host = state.primary?.trim() || state.node?.trim();
    if (host) return JSON.stringify(["no accounts", "host", host, who.id]);
  }
  return null;
}

/**
 * The same for what a window keeps (drafts.ts `Keeping`, #3795): "" when a node that answers says that nobody is signed in, null
 * when it cannot be told. An older launcher that names no ids is taken at the names it does tell, as `accountConfirmed` takes it.
 */
export function accountKey(state: AccountState | null): string | null {
  if (state?.reachable && !state.error && !state.replaced && state.accounts && !state.signedIn && !state.apiKey) return "";
  const who = whoIsIn(state);
  return windowOwner(state) ?? (state && who ? JSON.stringify(["unnamed", who.kind, state.primary ?? state.node ?? null, who.id]) : null);
}

/** The English table, for a launcher too old to send its own and for a key it lacks. */
export const ENGLISH: Record<string, string> = {
  AccountLabel: "Account",
  AccountsUnreachable: "The accounts server cannot be reached.",
  BackAction: "Back",
  BadName: "Usernames are 1-32 letters, digits, '.', '_' or '-'.",
  ContinueAction: "Continue",
  CompanyCancel: "Cancel",
  CompanyCode: "Enter this code on the page that opened in your browser: {0}",
  CompanyInvalidReply: "The server's sign-in reply could not be read.",
  CouldNotStart: "Could not start the sign-in.",
  CompanyDenied: "The company sign-in was refused or cancelled.",
  CompanySignIn: "Sign in with company account",
  CompanyTimedOut: "The company sign-in took too long. Start again.",
  CompanyWaiting: "Waiting for you to sign in and approve in the browser.",
  CreateAction: "Create account",
  CreateFirstHint: "The first account is the admin of {0}. Choose a username and a password.",
  CreateFirstTitle: "Create the first account on {0}",
  CreateInstead: "Create an account",
  CreateTitle: "Create an account on {0}",
  CreateHint: "Choose a username and a password",
  EmptyPasswordAsk: "Continue without a password?",
  FieldConfirmPassword: "Confirm password",
  FieldPassword: "Password",
  FieldNewPassword: "New password",
  FieldUsername: "Username",
  FirstAccountElsewhere: "{0} has no accounts yet. Its first account is made on {0} itself: run ragon in a terminal there, or ragon-admin node user add <name>. Running without sign-in until then.",
  NameTaken: "That username is taken.",
  NotNowAction: "Not now",
  PasswordChangeRequired: "Choose a new password to sign in.",
  PasswordMismatch: "The passwords do not match.",
  RetryAction: "Try again",
  SignInAction: "Sign in",
  DeviceHint: "Sign in from another device with a one-time code",
  SignInHint: "With the username and password of your account",
  SignInInstead: "I already have an account",
  SignInPaused: "Sign-in not accepted. After a failed attempt it is paused for {0}. Then check your username and password and try again.",
  SignInTitle: "Sign in to {0}",
  SignOutAction: "Sign out",
  SignedInAs: "Signed in as {0} ({1})",
  SignedInOnly: "Signed in to {0}",
  SigningIn: "Signing in…",
  PrimaryFingerprint: "Fingerprint: {0}",
  FirstTrustTitle: "Use {0}?",
  FirstTrustAsk: "Compare the fingerprint with the one that {0} shows in Admin, under Nodes. You are asked this once; from then on only the machine that proves it gets your sign-in.",
  ReplacesSignIn: "This replaces your sign-in at {0}.",
  IdentityChangedTitle: "The identity of {0} changed",
  IdentityChangedAsk: "This cluster's identity changed, so nothing was sent to it. Compare the new fingerprint with the one that {0} shows in Admin, under Nodes, then sign in again.",
  SignInAgainAction: "Sign in again",
  SignInElsewhereAction: "Sign in at another primary",
  LookingAtPrimary: "Asking {0} who it is…",
  NoIdentity: "{0} did not prove who it is, so you cannot sign in there.",
  SignInInTerminal: "{0} takes no username and password here. Sign in from a terminal: {1}",
  UnlinkedTitle: "You now use {0}",
  UnlinkedNote: "These used your old sign-in and stopped. Set them up again to use them here:",
  WrongCredentials: "Wrong username or password.",
};

/** A text of the table with `{0}`, `{1}`… filled in, English when the table lacks it. */
export function say(text: Record<string, string>, key: string, ...args: string[]): string {
  const template = text[key] ?? ENGLISH[key] ?? key;
  return template.replace(/\{(\d)\}/g, (whole, index: string) => args[Number(index)] ?? whole);
}

/** `[A-Za-z0-9._-]{1,32}`, the store's rule (screen.rs `valid_username`). */
export const validUsername = (name: string) => /^[A-Za-z0-9._-]{1,32}$/.test(name);

/** Which form the dialog shows: the first account and an account of one's own are both `create`. */
export type FormMode = "signIn" | "create";

export interface FormFields {
  username: string;
  password: string;
  confirm: string;
}

/** The field a check sends the focus back to. */
export type FieldName = keyof FormFields;

export type FormCheck =
  | { kind: "error"; key: string; field: FieldName }
  /** An empty password on a new account: asked once more, as the terminal asks. */
  | { kind: "askEmpty"; username: string }
  | { kind: "send"; username: string };

/** The terminal's checks in its order (screen.rs `submit`): the name, the passwords twice, the empty password. */
export function checkForm(mode: FormMode, fields: FormFields): FormCheck {
  const username = fields.username.trim();
  if (!validUsername(username)) return { kind: "error", key: "BadName", field: "username" };
  if (mode === "create" && fields.password !== fields.confirm) return { kind: "error", key: "PasswordMismatch", field: "password" };
  if (mode === "create" && fields.password === "") return { kind: "askEmpty", username };
  return { kind: "send", username };
}

/** desktop/shared/login.ts: the server's codes (signin_rpc.rs). */
export const WRONG_CREDENTIALS = -32001;
export const NAME_TAKEN = -32002;
export const UNREACHABLE = -32003;
export const PASSWORD_CHANGE_REQUIRED = -32005;
export const SIGN_IN_PAUSED = -32006;

/** What `account/signIn` resolves with (login.ts `SignInResult`). */
export type { CompanyStartAnswer } from "../../shared/login";

/** Admin's own grant: given, or why not, and for how many seconds no other password is checked (electron admin-connection.ts). */
export type AdminWants = "password" | "company" | "unknown" | null;
/**
 * What Admin lacks, and for which account on which node, all from one look of the main process. The
 * window's own account view may be older. `binding` is opaque and goes back with the password.
 */
export type AdminState = { wants: null } | { wants: Exclude<AdminWants, null>; binding: string; account: string; node: string };
export type AdminSignInAnswer = { ok: true } | { ok: false; reason: "changed" }
  | { ok: false; reason: "unreachable"; cause?: string } | { ok: false; reason: "password" | "limited"; seconds: number };

export type SignInAnswer =
  | { ok: true; username: string; role: string | null; mustChangePassword: boolean }
  | { ok: false; code: number | null; message: string };

/** The pause the launcher's words name (commands.rs `paused_line`): seconds, or minutes rounded up; null when they name none. */
function pauseText(message: string): string | null {
  const seconds = Number(/\b(\d+) s\b/.exec(message)?.[1] ?? 0);
  if (seconds <= 0) return null;
  return seconds < 120 ? `${seconds} s` : `${Math.ceil(seconds / 60)} min`;
}

/** A refusal in the user's words: a known code by the table, any other in the server's words. */
export function refusalText(text: Record<string, string>, answer: { code: number | null; message: string }): string {
  if (answer.code === WRONG_CREDENTIALS) return say(text, "WrongCredentials");
  const pause = answer.code === SIGN_IN_PAUSED ? pauseText(answer.message) : null;
  if (pause) return say(text, "SignInPaused", pause);
  if (answer.code === PASSWORD_CHANGE_REQUIRED) return say(text, "PasswordChangeRequired");
  if (answer.code === NAME_TAKEN) return say(text, "NameTaken");
  if (answer.code === UNREACHABLE) return `${say(text, "AccountsUnreachable")} ${answer.message}`.trim();
  return answer.message;
}

/** The node's name for the titles: the primary the window signs in to, else the gate's label. */
export const nodeName = (state: AccountState) => state.primary ?? state.node ?? "";

/** The one primary, as the account menu and Settings name it: "studio · BA78-16BF-…", or the name alone. */
export function primaryLine(state: AccountState): string | null {
  const name = nodeName(state);
  if (!name) return null;
  return state.fingerprint ? `${name} · ${state.fingerprint}` : name;
}

/** The header chip's words: "Signed in as ann (admin)". */
export function chipText(state: AccountState, view: Extract<AccountView, { kind: "signedIn" }>): string {
  return view.role ? say(state.text, "SignedInAs", view.user, view.role) : view.user;
}
