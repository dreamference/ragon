// The app side of the advisor (specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md s3, rulings 72, 73, 87): `/advisor <question>`
// consults through `ragon advise "<question>"`, and the session's "Advisor" line reads `ragon advise --status`.
// Both go through the launcher, the one reader of the advisor's node and level; nothing here opens a socket.

import fs from "node:fs";
import { command } from "./platform";

import { execTimed, resultLost } from "../../shared/server";

/** What the launcher knows about the advisor node and level. */
export interface AdvisorStatus { state: "on" | "off" | "unknown"; node: string | null; level: "auto" | "verdict" | "off" | null }
/** What `/advisor <question>` came to: the advice, or the one line that says why there is none. */
export type AdvisorAnswer = { ok: true; text: string } | { ok: false; reason: string };

/** How long a `/advisor` question waits for the advisor before the app says so (the hook's own limit is the launcher's). */
export const ADVISE_LIMIT_MS = 10 * 60_000;
const STATUS_LIMIT_MS = 10_000;

/**
 * The chat a run is made for: its folder and its thread. The launcher reads the air-gap level from both (a
 * project's `dreamference.toml`, the thread's own `/airgapped`), so a chat at `on` holds the run to it.
 */
export interface AdviseChat { cwd: string | null; thread: string | null }

/** What one `ragon advise ...` run came to; `status` null: it did not run or was killed at the limit. */
export interface AdviseRun { stdout: string; stderr: string; status: number | null; timedOut: boolean }
export type AdviseRunner = (ragon: string, args: string[], chat: AdviseChat, limitMs: number) => Promise<AdviseRun>;

/**
 * `ragon advise --status`: "advisor node: NAME (source)" or "advisor node: none", then "level: auto|verdict|off". A
 * level that is "(moot: ...)" has no effect: no session of this machine asks that node, so the advisor is off here.
 */
export function parseStatus(stdout: string, status: number | null): AdvisorStatus {
  if (status !== 0) return { state: "unknown", node: null, level: null };
  const node = /^advisor node: (.+?)(?: \([^)]*\))?$/m.exec(stdout)?.[1] ?? null;
  const level = /^level: (auto|verdict|off)\b/m.exec(stdout)?.[1] as "auto" | "verdict" | "off" | undefined;
  if (!level) return { state: "unknown", node: null, level: null };
  const named = node === null || node === "none" ? null : node;
  const moot = /^level: \w+ \(moot: /m.test(stdout);
  return { state: named && level !== "off" && !moot ? "on" : "off", node: named, level };
}

export const run: AdviseRunner = (ragon, args, { cwd, thread }, limitMs) =>
  new Promise((resolve) => {
    let spawned: ReturnType<typeof command>;
    try {
      spawned = command(ragon, args);
    } catch (error) {
      // Windows: a question of more than one line, and a ragon that is a script (`quoteForCmd`).
      return resolve({ stdout: "", stderr: (error as Error).message, status: null, timedOut: false });
    }
    execTimed(
      spawned.file,
      spawned.args,
      { timeout: limitMs, shell: spawned.shell, windowsHide: true, maxBuffer: 4 << 20, look: "The advisor may have been asked; its answer did not arrive.", ...(cwd && fs.existsSync(cwd) ? { cwd } : {}), env: { ...process.env, ...(thread ? { CODEX_THREAD_ID: thread } : {}) } },
      (error, stdout, stderr) => {
        const killed = error !== null && (error as { killed?: boolean }).killed === true;
        const code = error === null ? 0 : typeof (error as { code?: unknown }).code === "number" && !killed ? ((error as { code: number }).code) : null;
        resolve({ stdout: String(stdout), stderr: resultLost(error, stderr) ?? String(stderr), status: code, timedOut: killed });
      },
    );
  });

export async function advisorStatus(ragon: string, chat: AdviseChat, runner: AdviseRunner = run): Promise<AdvisorStatus> {
  const result = await runner(ragon, ["advise", "--status"], chat, STATUS_LIMIT_MS);
  return parseStatus(result.stdout, result.status);
}

/** The line the app shows when the advisor gave no answer in the time. */
export const timeoutLine = (minutes: number): string =>
  `The advisor did not answer within ${minutes} minute${minutes === 1 ? "" : "s"}; the chat goes on without its advice.`;

/** `ragon advise "<question>"` in the chat's folder; never throws: a refusal, a failure and the limit each come back as a line. */
export async function advise(ragon: string, question: string, chat: AdviseChat, limitMs: number = ADVISE_LIMIT_MS, runner: AdviseRunner = run): Promise<AdvisorAnswer> {
  const asked = question.trim();
  if (!asked) return { ok: false, reason: "Ask the advisor something: /advisor <question>." };
  // A question that starts with "--" would be read as a launcher option.
  const result = await runner(ragon, ["advise", asked.startsWith("--") ? ` ${asked}` : asked], chat, limitMs);
  if (result.timedOut) return { ok: false, reason: timeoutLine(Math.max(1, Math.round(limitMs / 60_000))) };
  if (result.status === 0 && result.stdout.trim()) return { ok: true, text: result.stdout.trim() };
  const said = (result.stderr || result.stdout).trim().replace(/^ragon advise: /, "");
  return { ok: false, reason: said || "The advisor gave no advice." };
}
