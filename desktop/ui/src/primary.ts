// The one primary this computer signs in to (specs/DREAMFERENCE_AUTH.md §8.3): what the window needs
// to say which primary it is, and to take another one in its place. The launcher does both
// (desktop/electron/src/primary.ts); PrimaryDialog.tsx asks, primary.test.ts tests this.
import type { AccountState } from "./account";

/** What a primary says it is before anything is sent to it; `error` when it could not be asked. */
export interface PrimaryLook {
  name: string;
  id: string;
  /** The SHA-256 of the authority it proved, in lower-case hex; null when it proved none. */
  certificate: string | null;
  accounts: boolean;
  passwordLogin: boolean;
  setup: boolean;
  /** It says this computer is its own machine, where the first account can be made. */
  local?: boolean;
  /** Whose sign-in this one would replace; null when nobody is signed in. */
  current: { name: string; id: string } | null;
  error: string | null;
}

/** Which primary, exactly as it was shown to the user, and whose sign-in they were told it replaces. */
export interface PrimaryChoice {
  choice: string;
  certificate: string;
  /** The id of the primary whose sign-in goes, or "no". */
  replace: string;
}

export type PrimaryAnswer =
  | { ok: true; username: string | null; role: string | null; unlinked: string[] }
  | { ok: false; code: number | null; message: string };

/**
 * A cluster's fingerprint as every surface shows it: the first ten bytes of the SHA-256 of its
 * authority, in upper-case groups of four. Null for anything that is not one.
 */
export function shortFingerprint(certificate: string | null | undefined): string | null {
  if (!certificate || !/^[0-9a-f]{64}$/i.test(certificate)) return null;
  return certificate.slice(0, 20).toUpperCase().match(/.{4}/g)!.join("-");
}

/** Why the user is asked: a first primary, another cluster than theirs, or theirs with another identity. */
export type PrimaryKind = "first" | "there" | "changed";

/** What the dialog can do about a primary once it said who it is. */
export type PrimaryStep =
  /** Confirming it is all: nobody is signed in elsewhere, so the window's own sign-in follows. */
  | "use"
  /** The form is filled in first, and the old sign-in stays until the new one worked. */
  | "signIn"
  /** Its accounts take no password here: the terminal signs in. */
  | "terminal"
  /** It has no account yet: the first one is made there. */
  | "setup"
  /** It proved no identity: nothing can be sent to it. */
  | "noIdentity";

export function primaryStep(look: PrimaryLook, kind: PrimaryKind): PrimaryStep {
  if (shortFingerprint(look.certificate) === null) return "noIdentity";
  if (!look.accounts || (look.current === null && (kind !== "changed" || look.setup))) return "use";
  if (look.setup) return "setup";
  return look.passwordLogin ? "signIn" : "terminal";
}

/** The state the sign-in form draws for a primary that is not the stored one yet. */
export function stateAt(state: AccountState | null, look: PrimaryLook): AccountState {
  return {
    lang: state?.lang ?? "en", text: state?.text ?? {}, reachable: true, accounts: true, passwordLogin: true, setup: false, local: false,
    node: look.name, primary: look.name, company: false, signedIn: false, user: null, role: null, apiKey: false, error: null,
  };
}
