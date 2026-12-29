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
  /** The primary's own id, which its display name does not tell apart; absent while it does not answer, and from an older launcher. */
  primaryId?: string;
  /** The short fingerprint of the authority this machine keeps for the primary (primary.ts); absent without one, and from an older launcher. */
  fingerprint?: string;
  /** Which API key is in use (a one-way mark of it, never the key); absent without one, and from an older launcher. */
  apiKeyId?: string;
  error: string | null;
  /** Another authority at the remembered name (ragon-rs/src/auth/pin.rs); absent from an older launcher. */
  replaced?: { name: string; id: string; certificate: string } | null;
  /** A primary was found and none is kept yet: it is shown once, with its fingerprint, before it is used. */
  firstTrust?: { name: string; id: string; certificate: string } | null;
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
  /** The primary proves another identity than the one kept: nothing goes to it before a new sign-in. */
  | { kind: "replaced"; name: string; id: string; certificate: string }
  /** The first primary of this machine: its name and fingerprint are confirmed once. */
  | { kind: "firstTrust"; name: string; id: string; certificate: string }
  | { kind: "signedIn"; user: string; role: string | null };

export function accountView(state: AccountState | null): AccountView {
  if (!state) return { kind: "none" };
  if (state.replaced) return { kind: "replaced", ...state.replaced };
  if (state.firstTrust) return { kind: "firstTrust", ...state.firstTrust };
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

/** Whether the face is a dialog over the window (the signed-in face is a chip in the header). */
export const isGate = (view: AccountView) => view.kind !== "none" && view.kind !== "signedIn";

/** The face that cannot be put away: the agent answers nobody until someone signs in. */
export const dismissible = (view: AccountView) => view.kind === "remoteSetup" || view.kind === "unreachable" || view.kind === "passwordUnavailable" || view.kind === "replaced" || view.kind === "firstTrust";

/**
 * Whether the account gate stands in front of the window (#4314): the one rule that commands (keys, menu, command menu), links
 * and the requests to the app-server ask. `popout`: a pop-out draws no dialog, so there only the faces that cannot be put away count.
 */
export function gateShut(state: AccountState | null, putAway: boolean, popout: boolean): boolean {
  const view = accountView(state);
  return isGate(view) && !(dismissible(view) && (putAway || popout));
}

/** What still goes to the app-server behind the gate: the start-up, reading, and ending what runs, each looked at and named. Anything else, a new method too, does not. */
const BEHIND_THE_GATE: ReadonlySet<string> = new Set([
  "app/list", "collaborationMode/list", "config/read", "configRequirements/read", "hooks/list", "mcpServerStatus/list", "model/list",
  "permissionProfile/list", "plugin/list", "plugin/read", "project/list", "project/read", "skills/list",
  "thread/list", "thread/queue/list", "thread/read", "thread/turns/list",
  "initialize", "thread/resume", "thread/unsubscribe", "thread/goal/get", "thread/search", "fs/getMetadata", "fs/readDirectory", "fs/readFile", "fs/watch", "fs/unwatch",
  "turn/interrupt", "thread/backgroundTerminals/clean", "thread/backgroundTerminals/terminate", "command/exec/terminate", "process/kill",
]);
export const behindTheGate = (method: string): boolean => BEHIND_THE_GATE.has(method);

/** What the user is told when something waits for a sign-in. */
export const SIGN_IN_FIRST = "Sign in first: nothing was sent or opened.";
/** And when the account could not be read: who would be sending is not known, so nothing is sent. */
export const ACCOUNT_UNREAD = "It could not be read which account is signed in, so nothing was sent. Try again in a moment.";
/** And when words are held back because the window may be another account's by now. */
export const OTHER_ACCOUNT = "It cannot be confirmed that this window still belongs to the account this was written for: it was not saved.";

/**
 * Who a complete reading says is in: an account, an API key, or a node that asks for neither. Null when nobody is, or
 * the node did not say. Only a reachable primary can. `id` tells this one from others of its
 * kind, null when an older launcher does not name it.
 */
function whoIsIn(state: AccountState | null): { kind: string; id: string | null } | null {
  if (!state?.reachable || state.error || state.replaced || state.firstTrust) return null;
  if (state.signedIn) return state.user?.trim() ? { kind: "account", id: state.user } : null;
  if (state.apiKey) return { kind: "API key", id: state.apiKeyId?.trim() ? state.apiKeyId : null };
  if (state.accounts && !state.setup) return null;
  return { kind: state.accounts ? "no account yet" : "no accounts", id: "" };
}

/** Whether it is confirmed who is in: what acting now needs (#4314). An older launcher, which names no ids, can say this too. */
export const accountConfirmed = (state: AccountState | null): boolean => whoIsIn(state) !== null;

/**
 * Which account the window's words belong to, to be compared after a wait (#4288), or null when that cannot be told: nobody
 * is confirmed, or without the ids. Each is named with its node, so none is taken for another; display names may be shared.
 */
export function windowOwner(state: AccountState | null): string | null {
  const who = whoIsIn(state);
  const node = state?.primaryId;
  return who && who.id !== null && node?.trim() ? JSON.stringify([who.kind, node, who.id]) : null;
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
export type AdminSignInAnswer = { ok: true } | { ok: false; reason: "changed" }
  | { ok: false; reason: "unreachable"; cause?: string } | { ok: false; reason: "password" | "limited"; seconds: number };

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
