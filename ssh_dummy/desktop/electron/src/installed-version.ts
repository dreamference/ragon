// Which version a started app runs on a machine that keeps two (trackers #216 and #1253,
// specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md §3). The icon, the link on PATH and `ragon app` name the old
// path, which keeps the version of the set-up. So the app there asks `ragon-rescue`, which reads the update
// record, and starts the installed version in its place. Without the set-up's folder nothing is asked.
//
// On Linux the program it starts keeps this one's AppArmor profile (`ragon-unpacked`), which lets the sandbox
// create its user namespace, so a version's folder needs no profile of its own.
//
// No `electron` import, so it is tested as is.

import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";

const ANSWER_LIMIT_MS = 30_000;
/** `ragon app` reads how the app ended for 3 seconds (`STARTUP_WATCH`), so the first one stays longer. */
export const WATCH_MS = 4_000;

export interface Machine {
  platform: string;
  state: string;
  rescue: string;
}

/** The folders of the set-up (`ragon-rs/update-rollback/src/platform.rs`), or null where there is none. */
export function machineOf(platform: string, env: NodeJS.ProcessEnv): Machine | null {
  switch (platform) {
    case "linux":
      return { platform, state: "/var/lib/ragon-update", rescue: "/usr/local/lib/ragon-generations/ragon-rescue" };
    case "darwin":
      return {
        platform, state: "/Library/Application Support/Ragon Update", rescue: "/usr/local/lib/ragon-generations/ragon-rescue",
      };
    case "win32": {
      const { ProgramData: data, ProgramFiles: programs } = env;
      if (!data || !programs) return null;
      return { platform, state: `${data}\\Ragon-Update`, rescue: `${programs}\\Ragon-Generations\\ragon-rescue.exe` };
    }
    default:
      return null;
  }
}

/**
 * The command line to start in place of `own`, or null when `own` goes on itself.
 *
 * @param own - `process.execPath` of a packaged app
 * @throws Error with one line for the user, when no version may start now
 */
export function installedVersion(own: string, machine = machineOf(process.platform, process.env)): string[] | null {
  if (machine === null || !fs.existsSync(machine.state)) return null;
  let said: string;
  try {
    said = execFileSync(machine.rescue, ["--which", "--", own], {
      encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], timeout: ANSWER_LIMIT_MS, windowsHide: true,
    }).trim();
  } catch (error) {
    // The folder without its program: the set-up was undone, or it never got that far.
    const { code, stdout } = error as NodeJS.ErrnoException & { stdout?: string };
    // On Windows every user may create it, so there a record without the program is not the set-up's.
    if (code === "ENOENT" && (machine.platform === "win32" || !hasRecord(machine.state))) return null;
    const why = String(stdout ?? "").trim() || (error instanceof Error ? error.message : String(error));
    throw new Error(refusal(why, machine));
  }
  let command: unknown;
  try {
    command = JSON.parse(said);
  } catch {
    command = null;
  }
  if (!Array.isArray(command) || command.length === 0 || !command.every((word) => typeof word === "string")) {
    throw new Error(refusal(`ragon-rescue answered ${said}`, machine));
  }
  return command.length === 1 && command[0] === own ? null : command;
}

/** Whether an update record is there: the machine's own, or one of a user with a client alone. */
function hasRecord(state: string): boolean {
  const folders = [state, ...fs.readdirSync(state).map((name) => `${state}/${name}`)];
  return folders.some((folder) => fs.existsSync(`${folder}/record.json`));
}

function refusal(why: string, machine: Machine): string {
  return `Ragon was not started: ${why.replace(/\.$/, "")}. \`${machine.rescue} --status\` says more.`;
}

/**
 * Starts the installed version, and says how this process ends: with its exit code if it ends while
 * `ragon app` watches, otherwise with 0.
 *
 * @param command - from {@link installedVersion}
 * @param args - what this app was started with
 */
export function startInstead(command: readonly string[], args: readonly string[], watchMs = WATCH_MS): Promise<number> {
  return new Promise((resolve, reject) => {
    // Detached and with the same output: it outlives this process and writes to the same log.
    const child = spawn(command[0], [...command.slice(1), ...args], { detached: true, stdio: "inherit" });
    const timer = setTimeout(() => {
      child.unref();
      resolve(0);
    }, watchMs);
    child.once("error", (error) => {
      clearTimeout(timer);
      reject(error);
    });
    child.once("exit", (code) => {
      clearTimeout(timer);
      resolve(code ?? 1);
    });
  });
}
