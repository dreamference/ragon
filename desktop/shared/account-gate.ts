// The desktop account rule (#4314), shared by the renderer and the process that carries out actions.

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
/**
 * Who a complete reading says is in: an account, an API key, or a node that asks for neither. Null when nobody is, or
 * the node did not say. Only a reachable primary can. `id` tells this one from others of its
 * kind, null when an older launcher does not name it.
 */
export function whoIsIn(state: AccountState | null): { kind: string; id: string | null } | null {
  if (!state?.reachable || state.error || state.replaced || state.firstTrust) return null;
  if (state.signedIn) return state.user?.trim() ? { kind: "account", id: state.user } : null;
  if (state.apiKey) return { kind: "API key", id: state.apiKeyId?.trim() ? state.apiKeyId : null };
  if (state.accounts && !state.setup) return null;
  return { kind: state.accounts ? "no account yet" : "no accounts", id: "" };
}

/** Whether it is confirmed who is in: what acting now needs (#4314). An older launcher, which names no ids, can say this too. */
export const accountConfirmed = (state: AccountState | null): boolean => whoIsIn(state) !== null;
