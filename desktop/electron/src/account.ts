// The desktop window's own account (docs/dev/desktop.md, "Accounts"; specs/DREAMFERENCE_AUTH.md
// §8.3): what the window shows comes from `ragon login status --json`, the launcher's reading of the
// same auth.json the agent's server reads, with the string table in the user's language; a sign-in
// or a first account goes through the app-server's `account/ragon/signIn` (login.ts), a sign-out
// through its `account/logout`, so the running server reloads its auth and no thread closes.
//
// The window's messages are vetted against ragon-rs/web/policy.json (`desktopAccount`) before they
// reach here; the password is only ever in the request's body on the server's stdin, never in an
// argument, a log line or an answer. No Electron here, so this tests on its own.


import type { Requester } from "../../shared/login";
import { command } from "./platform";
import { execTimed, resultLost } from "../../shared/server";
import { noRagon } from "./bridge";

/** What the window is drawn from. */
export interface AccountState {
  /** The language of `text`, a two-letter code. */
  lang: string;
  /** The launcher's string table in `lang` (strings.rs), placeholders `{0}`… unfilled. */
  text: Record<string, string>;
  /** The gate answered its info page. */
  reachable: boolean;
  /** The node runs accounts; without them the window shows nothing of this. */
  accounts: boolean;
  passwordLogin?: boolean;
  /** The node still needs its first account, and `local`: this machine is the node itself. */
  setup: boolean;
  local: boolean;
  node: string | null;
  primary: string | null;
  /** Company sign-in can be started on this node. */
  company: boolean;
  signedIn: boolean;
  user: string | null;
  role: string | null;
  apiKey: boolean;
  /** The primary's own id, and a one-way mark of the API key in use: absent when there is none, and from an older launcher. */
  primaryId?: string;
  apiKeyId?: string;
  error: string | null;
  /** The primary at the remembered name shows another authority: the window asks once whether to trust it (pin.rs). */
  replaced: { name: string; certificate: string } | null;
}

/** `ragon login status --json` asks the node once; a slow gate waits ten seconds. */
const TIMEOUT_MS = 20_000;

const str = (value: unknown): string | null => (typeof value === "string" ? value : null);

/** A certificate's SHA-256 as `ragon login status --json` names it. */
const FINGERPRINT = /^[0-9a-f]{64}$/;

function replaced(value: unknown): AccountState["replaced"] {
  const { name, certificate } = (value ?? {}) as Record<string, unknown>;
  return typeof name === "string" && typeof certificate === "string" && FINGERPRINT.test(certificate) ? { name, certificate } : null;
}

/** The state's JSON: the last line of the output that is an object (a notice may come first). */
export function parseState(stdout: string): AccountState {
  const line = stdout.split("\n").map((text) => text.trim()).filter((text) => text.startsWith("{")).pop();
  if (!line) throw new Error("ragon login status --json printed nothing: this ragon is older than the app");
  const value = JSON.parse(line) as Record<string, unknown>;
  const text: Record<string, string> = {};
  if (value.text && typeof value.text === "object") {
    for (const [key, template] of Object.entries(value.text as Record<string, unknown>)) {
      if (typeof template === "string") text[key] = template;
    }
  }
  return {
    lang: str(value.lang) ?? "en",
    text,
    reachable: value.reachable === true && ["accounts", "setup", "signedIn", "apiKey"].every((key) => typeof value[key] === "boolean"),
    accounts: value.accounts === true,
    passwordLogin: value.passwordLogin === true || (value.passwordLogin === undefined && value.local === true),
    setup: value.setup === true,
    local: value.local === true,
    node: str(value.node),
    primary: str(value.primary),
    company: value.company === true,
    signedIn: value.signedIn === true,
    user: str(value.user),
    role: str(value.role),
    apiKey: value.apiKey === true,
    primaryId: str(value.primaryId) ?? undefined,
    apiKeyId: str(value.apiKeyId) ?? undefined,
    error: str(value.error),
    replaced: replaced(value.replaced),
  };
}

/**
 * The launcher's environment with the app's language when the user's own environment names none:
 * a desktop app started from the dock or the start menu has no `LANG`.
 */
export function withLocale(env: NodeJS.ProcessEnv, locale: string): NodeJS.ProcessEnv {
  if (["LC_ALL", "LC_MESSAGES", "LANG"].some((name) => (env[name] ?? "") !== "")) return env;
  const lang = /^[A-Za-z]{2,3}/.exec(locale)?.[0]?.toLowerCase();
  return lang ? { ...env, LANG: `${lang}.UTF-8` } : env;
}

/** Runs `ragon` with arguments only (never a password); resolves with what it printed. */
export type Run = (ragon: string, args: string[], env: NodeJS.ProcessEnv) => Promise<string>;

export const runRagon: Run = (ragon, args, env) =>
  new Promise((resolve, reject) => {
    const started = command(ragon, args);
    execTimed(started.file, started.args, { env, timeout: TIMEOUT_MS, shell: started.shell, windowsHide: true, look: "Look at the sign-in state." }, (error, stdout, stderr) => {
      if (error) reject(new Error(resultLost(error, stderr) ?? String(stderr || stdout || error.message).trim()));
      else resolve(String(stdout));
    });
  });

/** The window's state: `ragon login status --json` in the app's language. */
export async function accountState(ragon: string, locale: string, run: Run = runRagon, env: NodeJS.ProcessEnv = process.env): Promise<AccountState> {
  return parseState(await run(ragon, ["login", "status", "--json"], withLocale(env, locale)));
}

/**
 * The user's yes to the primary that replaced the remembered one: the launcher keeps the pins, for
 * this app, the editor and the terminal alike, and trusts the new one only while it still shows the
 * certificate the question named. Resolves with whether it did, else its words.
 */
export async function trustPrimary(ragon: string | null, certificate: string, locale: string, run: Run = runRagon, env: NodeJS.ProcessEnv = process.env): Promise<{ ok: boolean; message: string | null }> {
  if (!ragon) return { ok: false, message: noRagon() };
  if (!FINGERPRINT.test(certificate)) return { ok: false, message: "That is not a certificate's fingerprint." };
  try {
    await run(ragon, ["login", "--reset-pin", "--certificate", certificate], withLocale(env, locale));
    return { ok: true, message: null };
  } catch (error) {
    // The launcher's reason is its last line; warnings of its start may come before it.
    const said = (error instanceof Error ? error.message : String(error)).trim().split("\n").pop() ?? "";
    return { ok: false, message: said.replace(/^Error: /, "") };
  }
}

/**
 * Signs out: the running server's `account/logout` (it reloads its auth and tells every window with
 * `account/updated`), else `ragon logout` when no server runs. Resolves with whether it worked.
 */
export async function signOut(server: Requester, ragon: string | null, run: Run = runRagon, env: NodeJS.ProcessEnv = process.env): Promise<{ ok: boolean; message: string | null }> {
  try {
    const answer = (await server.request("account/logout", undefined)) as { error?: { message?: unknown } } | undefined;
    if (answer?.error) return { ok: false, message: str(answer.error.message) ?? "Signing out failed." };
    return { ok: true, message: null };
  } catch (error) {
    if (!ragon) return { ok: false, message: error instanceof Error ? error.message : String(error) };
    try {
      await run(ragon, ["logout"], env);
      return { ok: true, message: null };
    } catch (failed) {
      return { ok: false, message: failed instanceof Error ? failed.message : String(failed) };
    }
  }
}
