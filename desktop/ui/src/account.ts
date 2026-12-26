// The desktop window's own account (docs/dev/desktop.md, "Accounts"; specs/DREAMFERENCE_AUTH.md
// §8.3): which of the three faces the window shows (create the first account, sign in, the account
// with sign out), the terminal flow's checks in its order (the name, the passwords twice, then
// "continue without a password?"), and the error codes in the user's words. The words are the
// launcher's string table (ragon-rs/src/auth/strings.rs) that `ragon login status --json` sends in
// the user's language, so the window says what the terminal says, in each language the app ships.
// No React and no bridge here: AccountGate.tsx draws this, account.test.ts tests it.

/** `ragon login status --json` (desktop/electron/src/account.ts `AccountState`). */
export interface AccountState {
  lang: string;
  text: Record<string, string>;
  reachable: boolean;
  accounts: boolean;
  passwordLogin?: boolean;
  setup: boolean;
  local: boolean;
  node: string | null;
  primary: string | null;
  /** Company sign-in can be started on this node (the mode is on and the provider is set up). */
  company?: boolean;
  signedIn: boolean;
  user: string | null;
  role: string | null;
  apiKey: boolean;
  error: string | null;
  /** Another authority at the remembered name (ragon-rs/src/auth/pin.rs); absent from an older launcher. */
  replaced?: { name: string; certificate: string } | null;
}

/** What the window shows of the account. */
export type AccountView =
  /** Accounts off, an API key in use, or nothing known: no gate and no chip. */
  | { kind: "none" }
  /** Accounts on, no account yet, and this machine is the node: the first account (the admin). */
  | { kind: "createFirst" }
  /** No account yet but the node is another machine: its first account is made there. */
  | { kind: "remoteSetup" }
  | { kind: "passwordUnavailable" }
  /** Accounts on and signed out. */
  | { kind: "signIn" }
  /** The node could not be asked (a changed certificate, say): its words, Try again or Not now. */
  | { kind: "unreachable"; error: string }
  /** The primary was replaced: one question, whether to trust the new one. */
  | { kind: "replaced"; name: string; certificate: string }
  | { kind: "signedIn"; user: string; role: string | null };

export function accountView(state: AccountState | null): AccountView {
  if (!state) return { kind: "none" };
  if (state.replaced) return { kind: "replaced", ...state.replaced };
  if (state.signedIn && state.user) return { kind: "signedIn", user: state.user, role: state.role };
  if (state.reachable && state.accounts) {
    if (state.apiKey) return { kind: "none" };
    if (state.setup) return state.local ? { kind: "createFirst" } : { kind: "remoteSetup" };
    if (state.passwordLogin === false) return { kind: "passwordUnavailable" };
    return { kind: "signIn" };
  }
  if (!state.reachable && state.error) return { kind: "unreachable", error: state.error };
  return { kind: "none" };
}

/** Where the browser's pages keep the signed-in account's token (admin/transport.ts); every one of them hears when it changes. */
export const ACCOUNT_TOKEN_KEY = "ragon.account.token";

/**
 * Which account a window's messages belong to (drafts.ts `Keeping`): "" when nobody is signed in, null when that cannot be told.
 * The node and the name are all the window is told; a node that does not answer proves neither.
 */
export function accountKey(state: Pick<AccountState, "reachable" | "accounts" | "signedIn" | "user" | "apiKey"> & Partial<Pick<AccountState, "node" | "primary" | "replaced">> | null): string | null {
  if (!state?.reachable || state.replaced) return null;
  if (!state.accounts) return "no accounts";
  if (state.signedIn) return state.user ? JSON.stringify([state.primary ?? state.node ?? null, state.user]) : null;
  return state.apiKey ? "an API key" : "";
}

/** Whether the face is a dialog over the window (the signed-in face is a chip in the header). */
export const isGate = (view: AccountView) => view.kind !== "none" && view.kind !== "signedIn";

/** The face that cannot be put away: the agent answers nobody until someone signs in. */
export const dismissible = (view: AccountView) => view.kind === "remoteSetup" || view.kind === "unreachable" || view.kind === "passwordUnavailable" || view.kind === "replaced";

/** The English table, for a launcher too old to send its own and for a key it lacks. */
export const ENGLISH: Record<string, string> = {
  AccountLabel: "Account",
  AccountsUnreachable: "The accounts server cannot be reached.",
  BackAction: "Back",
  BadName: "Usernames are 1-32 letters, digits, '.', '_' or '-'.",
  ContinueAction: "Continue",
  CompanyCancel: "Cancel",
  CompanyCode: "Check that this code is shown on the page that opened in your browser: {0}",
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
  ReplacedAsk: "{0} was replaced or set up again: its certificate is not the one this computer remembers. Trust the new one?",
  ReplacedTitle: "{0} was replaced",
  RetryAction: "Try again",
  SignInAction: "Sign in",
  DeviceHint: "Sign in from another device with a one-time code",
  SignInHint: "With the username and password of your account",
  SignInInstead: "I already have an account",
  SignInTitle: "Sign in to {0}",
  SignOutAction: "Sign out",
  SignedInAs: "Signed in as {0} ({1})",
  SignedInOnly: "Signed in to {0}",
  SigningIn: "Signing in…",
  TrustAction: "Trust the new one",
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

/** What `account/signIn` resolves with (login.ts `SignInResult`). */
/** What the main process answers to the company sign-in's start (electron/src/company-login.ts). */
export type CompanyStartAnswer =
  | { ok: true; loginId: string; userCode: string; timeoutMs: number }
  | { ok: false; message: string };

/** Admin's own grant: given, or why not, and for how many seconds no other password is checked (electron admin-connection.ts). */
export type AdminWants = "password" | "company" | "unknown" | null;
/**
 * What Admin lacks, and for which account on which node, all from one look of the main process. The
 * window's own account view may be older. `binding` is opaque and goes back with the password.
 */
export type AdminState = { wants: null } | { wants: Exclude<AdminWants, null>; binding: string; account: string; node: string };
export type AdminSignInAnswer = { ok: true } | { ok: false; reason: "changed" | "unreachable" } | { ok: false; reason: "password" | "limited"; seconds: number };

export type SignInAnswer =
  | { ok: true; username: string; role: string | null; mustChangePassword: boolean }
  | { ok: false; code: number | null; message: string };

/** A refusal in the user's words: a known code by the table, any other in the server's words. */
export function refusalText(text: Record<string, string>, answer: { code: number | null; message: string }): string {
  if (answer.code === WRONG_CREDENTIALS) return say(text, "WrongCredentials");
  if (answer.code === PASSWORD_CHANGE_REQUIRED) return say(text, "PasswordChangeRequired");
  if (answer.code === NAME_TAKEN) return say(text, "NameTaken");
  if (answer.code === UNREACHABLE) return `${say(text, "AccountsUnreachable")} ${answer.message}`.trim();
  return answer.message;
}

/** The node's name for the titles: the primary the window signs in to, else the gate's label. */
export const nodeName = (state: AccountState) => state.primary ?? state.node ?? "";

/** The header chip's words: "Signed in as ann (admin)". */
export function chipText(state: AccountState, view: Extract<AccountView, { kind: "signedIn" }>): string {
  return view.role ? say(state.text, "SignedInAs", view.user, view.role) : view.user;
}
