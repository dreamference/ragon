// The one primary this computer signs in to (specs/DREAMFERENCE_AUTH.md §8.3): what another one on the
// network is, before anything is sent to it, and the sign-in that takes the place of the stored one.
// Both are the launcher's own commands, so the terminal, the app and the editor keep one sign-in and
// one rule: `ragon login --primary <name> --look --json` only reads, and
// `ragon login --primary <name> --fingerprint <sha256> …` acts only while the primary still proves the
// authority the user was shown. A password goes over standard input, never as an argument.
// Shared by the desktop app's main process and the editor extension's host. No Electron here.
import { withLocale } from "./account";
import { noRagon } from "./bridge";
import { command } from "./platform";
import { execTimed, ONLY_READS, resultLost } from "../../shared/server";

/** What `--look` says of a primary; `error` when it could not be asked, and then nothing else counts. */
export interface PrimaryLook {
  name: string;
  id: string;
  /** The SHA-256 of the authority it proved; null when it proved none. */
  certificate: string | null;
  accounts: boolean;
  passwordLogin: boolean;
  /** It has no account yet: its first one is made on the machine itself. */
  setup: boolean;
  /** It says this computer is its own machine, where the first account can be made. */
  local?: boolean;
  /** Whose sign-in this one would replace; null when nobody is signed in. */
  current: { name: string; id: string } | null;
  error: string | null;
}

export type PrimaryAnswer =
  /** `unlinked`: what no longer works without the old sign-in, a line each. */
  | { ok: true; username: string | null; role: string | null; unlinked: string[] }
  | { ok: false; code: number | null; message: string };

export interface PrimaryForm {
  mode: "signIn" | "create";
  username: string;
  password: string;
  newPassword?: string;
}

/** Which primary, as the user was shown it, and whose sign-in they were told it replaces. */
export interface PrimaryChoice {
  choice: string;
  certificate: string;
  /** The id of that sign-in's primary; null when the user was told of none. */
  replaces: string | null;
}

/** Runs `ragon` with `input` on its standard input; resolves with what it printed. */
export type RunWithInput = (ragon: string, args: string[], env: NodeJS.ProcessEnv, input?: string) => Promise<string>;

/** Finding the primary by name and signing in there each wait for the network. */
const TIMEOUT_MS = 60_000;

export const runWithInput: RunWithInput = (ragon, args, env, input) =>
  new Promise((resolve, reject) => {
    const started = command(ragon, args);
    const look = args.includes("--look") ? ONLY_READS : "Look at the sign-in state.";
    execTimed(started.file, started.args, { env, timeout: TIMEOUT_MS, shell: started.shell, windowsHide: true, input: input ?? "", look }, (error, stdout, stderr) => {
      if (error) reject(new Error(resultLost(error, stderr) ?? String(stderr || stdout || error.message).trim()));
      else resolve(String(stdout));
    });
  });

/** A name or id `--primary` takes, and nothing that reads as an address or an option. */
const CHOICE = /^[A-Za-z0-9][A-Za-z0-9_-]{0,62}$/;
/** A primary's id, and nothing that reads as an option. */
const ID = /^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$/;
const CERTIFICATE = /^[0-9a-f]{64}$/;

const str = (value: unknown): string | null => (typeof value === "string" ? value : null);
const words = (error: unknown): string => {
  // The launcher's reason is its last line; warnings of its start may come before it.
  const last = (error instanceof Error ? error.message : String(error)).trim().split("\n").pop() ?? "";
  return last.replace(/^Error: /, "");
};

/** The answer: the last line of the output that is an object (a notice may come first). */
function lastObject(stdout: string): Record<string, unknown> {
  const line = stdout.split("\n").map((text) => text.trim()).filter((text) => text.startsWith("{")).pop();
  if (!line) throw new Error("ragon login --primary printed no answer: this ragon is older than the app");
  return JSON.parse(line) as Record<string, unknown>;
}

const NO_ANSWER = "The primary could not be asked who it is.";
const noLook = (error: string): PrimaryLook =>
  ({ name: "", id: "", certificate: null, accounts: false, passwordLogin: false, setup: false, current: null, error });

/** What the primary `choice` is. It reads only: nothing is stored, and no credential leaves this computer. Never throws. */
export async function lookPrimary(ragon: string | null, choice: string, locale: string, run: RunWithInput = runWithInput, env: NodeJS.ProcessEnv = process.env): Promise<PrimaryLook> {
  if (!ragon) return noLook(noRagon());
  if (!CHOICE.test(choice)) return noLook("That is not the name of a primary.");
  try {
    const value = lastObject(await run(ragon, ["login", "--primary", choice, "--look", "--json"], withLocale(env, locale)));
    const error = str(value.error);
    if (error !== null) return noLook(error || NO_ANSWER);
    const certificate = str(value.certificate);
    const old = value.current as Record<string, unknown> | null | undefined;
    const current = old ? { name: str(old.name) ?? "", id: str(old.id) ?? "" } : null;
    // Whose sign-in would go is not known, so the user could not be told.
    if (current && (!current.name || !ID.test(current.id))) return noLook("It cannot be read which primary this computer is signed in at.");
    return {
      name: str(value.name) ?? choice,
      id: str(value.id) ?? "",
      certificate: certificate !== null && CERTIFICATE.test(certificate) ? certificate : null,
      accounts: value.accounts === true,
      passwordLogin: value.passwordLogin === true,
      setup: value.setup === true,
      ...(value.local === true ? { local: true } : {}),
      current,
      error: null,
    };
  } catch (error) {
    return noLook(words(error) || NO_ANSWER);
  }
}

/**
 * Makes `choice` this computer's primary: with `form` by signing in there, without one by confirming it
 * alone (nobody is signed in, or it has no accounts). The launcher refuses, and changes nothing, when the
 * primary no longer proves `certificate`, and when a sign-in is stored that is not at `replaces`: one made in another window meanwhile stays. A sign-in
 * that fails leaves the old one as it was. Never throws.
 */
export async function takePrimary(ragon: string | null, to: PrimaryChoice, form: PrimaryForm | null, locale: string, run: RunWithInput = runWithInput, env: NodeJS.ProcessEnv = process.env): Promise<PrimaryAnswer> {
  const refused = (message: string): PrimaryAnswer => ({ ok: false, code: null, message });
  if (!ragon) return refused(noRagon());
  if (!CHOICE.test(to.choice)) return refused("That is not the name of a primary.");
  if (!CERTIFICATE.test(to.certificate)) return refused("That is not a certificate's fingerprint.");
  if (to.replaces !== null && !ID.test(to.replaces)) return refused("That is not the id of a primary.");
  const args = ["login", "--primary", to.choice, "--fingerprint", to.certificate,
    ...(to.replaces !== null ? ["--replace", "--replaces", to.replaces] : []), ...(form ? ["--form-stdin"] : []), "--json"];
  try {
    const value = lastObject(await run(ragon, args, withLocale(env, locale), form ? `${JSON.stringify(form)}\n` : undefined));
    if (value.ok === true) {
      const unlinked = Array.isArray(value.unlinked) ? value.unlinked.filter((line): line is string => typeof line === "string") : [];
      return { ok: true, username: str(value.username), role: str(value.role), unlinked };
    }
    return { ok: false, code: typeof value.code === "number" ? value.code : null, message: str(value.message) ?? "Signing in failed." };
  } catch (error) {
    return refused(words(error));
  }
}

/** The account messages of a window about another primary (policy.json `desktopAccount`). */
export const PRIMARY_MESSAGES = ["account/lookPrimary", "account/usePrimary", "account/signInAt", "account/replacePasswordAt"] as const;
export const isPrimaryMessage = (type: string): boolean => (PRIMARY_MESSAGES as readonly string[]).includes(type);

/** One of them, already held to the policy's fields: the launcher's answer. */
export function primaryMessage(message: { type: string; [field: string]: unknown }, ragon: string | null, locale: string, run: RunWithInput = runWithInput, env: NodeJS.ProcessEnv = process.env): Promise<PrimaryLook | PrimaryAnswer> {
  if (message.type === "account/lookPrimary") return lookPrimary(ragon, message.choice as string, locale, run, env);
  const to: PrimaryChoice = { choice: message.choice as string, certificate: message.certificate as string, replaces: message.replace === "no" ? null : (message.replace as string) };
  if (message.type === "account/usePrimary") return takePrimary(ragon, to, null, locale, run, env);
  const [username, password] = [message.username as string, message.password as string];
  const form: PrimaryForm = message.type === "account/replacePasswordAt"
    ? { mode: "signIn", username, password, newPassword: message.newPassword as string }
    : { mode: message.mode as PrimaryForm["mode"], username, password };
  return takePrimary(ragon, to, form, locale, run, env);
}
