// The PATH of a thread that works in a desk folder (specs/DREAMFERENCE_RAGON_DESK_WORK.md §4.2, §6.1).
// The folder test and the value are the launcher's (`ragon desk shell-path`), so the terminal, `ragon
// web` and this window agree by construction; this process only asks, before it vets a thread
// opener, and passes the answer to the policy (shared/policy.ts `deskShellPath`).

import path from "node:path";
import { command } from "./platform";
import { execTimed } from "../../shared/server";

/** Runs `ragon <args>` with the app-server's environment; resolves its stdout, or null when it did not answer. */
export type DeskRun = (ragon: string, args: string[], env: NodeJS.ProcessEnv) => Promise<string | null>;

const runRagon: DeskRun = (ragon, args, env) =>
  new Promise((resolve) => {
    const run = command(ragon, args);
    execTimed(run.file, run.args, { timeout: 10_000, shell: run.shell, windowsHide: true, env }, (error, stdout) => {
      resolve(error ? null : String(stdout));
    });
  });

/**
 * The PATH for a thread in `cwd`, or null for a code project, a relative folder, or an answer that
 * did not come: a failure leaves the user's own PATH alone. `env` is the app-server's, so the
 * inherited PATH is the one its commands would have had.
 */
export async function deskShellPath(
  ragon: string,
  cwd: string,
  view: "files" | "code" | null,
  env: NodeJS.ProcessEnv,
  run: DeskRun = runRagon,
): Promise<string | null> {
  if (!path.isAbsolute(cwd) && !path.win32.isAbsolute(cwd)) return null;
  const out = await run(ragon, ["desk", "shell-path", cwd, ...(view ? ["--view", view] : [])], env);
  const value = out?.split(/\r?\n/)[0]?.trim() ?? "";
  return value === "" ? null : value;
}

/** The folder and the window's view choice a thread opener names, for `deskShellPath`; null for any other message. */
export function openerFolder(message: unknown, openers: ReadonlySet<string>): { cwd: string; view: "files" | "code" | null } | null {
  if (typeof message !== "object" || message === null) return null;
  const { method, params } = message as { method?: unknown; params?: unknown };
  if (typeof method !== "string" || !openers.has(method) || typeof params !== "object" || params === null) return null;
  const { cwd, deskView } = params as { cwd?: unknown; deskView?: unknown };
  if (typeof cwd !== "string") return null;
  return { cwd, view: deskView === "files" || deskView === "code" ? deskView : null };
}
