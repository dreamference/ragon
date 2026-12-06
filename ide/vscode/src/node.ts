/**
 * Finding `ragon` and running it for the extension (spec §3.2, §3.1).
 *
 * The finder tries, in order: the setting `ragon.executable`, `ragon` on the `PATH` of the extension
 * host (in a remote window, the remote machine's), then the places the installer puts it. Nothing
 * found is an answer too: the panel shows the install help. The child is `ragon -c
 * features.code_mode_host=true app-server`, the same command the desktop app runs, its stdout
 * framed as JSON lines by the shared `ChildProcess` and restarted after an unexpected exit.
 *
 * No editor API here: the setting, the environment and the file test arrive as arguments.
 */
import fs from "node:fs";
import path from "node:path";

import { ChildProcess, type ChildEvents, type RestartPolicy } from "../../../desktop/shared/server";
import { STRINGS } from "./strings";

/** Which step of the finder answered: the panel shows it. */
export type FoundVia = "setting" | "path" | "install";
export type Found = { path: string; via: FoundVia };

/** The release page: the only link the panel offers when nothing is found (§3.2 step 4). */
export const RELEASE_PAGE = "https://github.com/dreamference/ragon/releases";
export const INSTALL_COMMAND = STRINGS.installCommandPosix;
export const WINDOWS_INSTALL_COMMAND = STRINGS.installCommandWindows;

export interface FinderInput {
  /** The value of `ragon.executable`, "" or undefined when unset. */
  setting?: string;
  env?: NodeJS.ProcessEnv;
  platform?: NodeJS.Platform;
  home?: string;
  /** Whether a path is a file that can be run; tests replace it. */
  isFile?: (candidate: string) => boolean;
}

function runnableFile(candidate: string, platform: NodeJS.Platform = process.platform): boolean {
  try {
    const stat = fs.statSync(candidate);
    if (!stat.isFile()) return false;
    if (platform !== "win32") {
      fs.accessSync(candidate, fs.constants.X_OK);
      // Root passes access(X_OK) on some systems even without an execute bit; require one too.
      if ((stat.mode & 0o111) === 0) return false;
    }
    return true;
  } catch {
    return false;
  }
}

/** The installer's places for `ragon`, in the order tried (§3.2 step 3). */
export function installLocations(platform: NodeJS.Platform, env: NodeJS.ProcessEnv, home: string): string[] {
  if (platform === "win32") {
    const local = env.LOCALAPPDATA;
    const dir = env.RAGON_INSTALL_DIR;
    return [
      ...(dir && path.win32.isAbsolute(dir) ? [path.win32.join(dir, "ragon.exe")] : []),
      ...(local && path.win32.isAbsolute(local) ? [path.win32.join(local, "Programs", "Ragon", "bin", "ragon.exe")] : []),
    ];
  }
  const absoluteHome = Boolean(home) && path.posix.isAbsolute(home);
  const places = absoluteHome ? [path.posix.join(home, ".local", "bin", "ragon")] : [];
  if (platform === "darwin") {
    places.push("/Applications/Ragon.app/Contents/Resources/ragon");
    if (absoluteHome) {
      places.push(path.posix.join(home, "Applications", "Ragon.app", "Contents", "Resources", "ragon"));
    }
  }
  return places;
}

/** Steps 1 to 3 of §3.2; null is step 4 (nothing found). A setting that is not an absolute path or names no executable file does not fall through silently: it is returned as null so the panel can say so. */
export function findRagon(input: FinderInput = {}): Found | null {
  const env = input.env ?? process.env;
  const platform = input.platform ?? process.platform;
  const isFile = input.isFile ?? ((candidate) => runnableFile(candidate, platform));
  const windows = platform === "win32";
  const absolute = windows ? path.win32.isAbsolute : path.posix.isAbsolute;
  const setting = input.setting?.trim();
  if (setting) {
    if (!absolute(setting)) return null;
    return isFile(setting) ? { path: setting, via: "setting" } : null;
  }
  const name = windows ? "ragon.exe" : "ragon";
  const join = windows ? path.win32.join : path.posix.join;
  // Only absolute entries: an empty or relative one would be read against the workspace folder.
  for (const dir of (env.PATH ?? env.Path ?? "").split(windows ? ";" : ":").filter(Boolean)) {
    if (!absolute(dir)) continue;
    const candidate = join(dir, name);
    if (isFile(candidate)) return { path: candidate, via: "path" };
  }
  const home = input.home ?? env.HOME ?? env.USERPROFILE ?? "";
  for (const candidate of installLocations(platform, env, home)) {
    if (isFile(candidate)) return { path: candidate, via: "install" };
  }
  return null;
}

/** What the panel shows when `findRagon` answers null. */
export function notInstalled(
  setting?: string,
  platform: NodeJS.Platform = process.platform,
): { message: string; command: string; link: string } {
  const named = setting?.trim();
  const absolute = platform === "win32" ? path.win32.isAbsolute : path.posix.isAbsolute;
  let message: string = STRINGS.notInstalled;
  if (named) {
    message = absolute(named)
      ? `${STRINGS.executableNotRunnable}: ${named}`
      : `${STRINGS.executableMustBeAbsolute}: ${named}`;
  }
  return {
    message,
    command: platform === "win32" ? WINDOWS_INSTALL_COMMAND : INSTALL_COMMAND,
    link: RELEASE_PAGE,
  };
}

/** The arguments of the child, the same as the desktop app's (§3.1). */
export const APP_SERVER_ARGS = ["-c", "features.code_mode_host=true", "app-server"];

export const DEFAULT_RESTART: RestartPolicy = { max: 5, delayMs: 500, maxDelayMs: 8_000 };

/** The child's environment: log settings as the desktop app sets them. */
export function childEnvironment(env: NodeJS.ProcessEnv = process.env): NodeJS.ProcessEnv {
  return { ...env, LOG_FORMAT: "json", RUST_LOG: env.RUST_LOG ?? "warn" };
}

/** A `ragon app-server` child for a found binary: start it, write to it, hear its lines. */
export function appServer(found: Found, events: ChildEvents, options: { env?: NodeJS.ProcessEnv; cwd?: string; restart?: RestartPolicy | null } = {}): ChildProcess {
  return new ChildProcess(
    { file: found.path, args: APP_SERVER_ARGS, env: childEnvironment(options.env), cwd: options.cwd },
    events,
    { restart: options.restart === null ? undefined : (options.restart ?? DEFAULT_RESTART) },
  );
}
