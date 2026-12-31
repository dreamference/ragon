// The app window's side of `ragon app-server` (specs/DREAMFERENCE_RAGON_DESKTOP.md §4.3), the
// pure half.
//
// The window speaks Codex's app-server protocol: one JSON object per line on the server's stdin
// and stdout, without JSON-RPC's `"jsonrpc"` field. Everything the window sends passes the policy
// first (policy.ts, the rules of `ragon-rs/web/policy.json` that `ragon web` enforces too), so a bug
// in the UI cannot reach a method that would replace Ragon's prompt, provider or policy, pair
// the machine with the upstream vendor, or upload anything. Everything the server writes passes
// `classify`, and `BusyTracker` keeps the marker Night Shift reads to know whether a turn is
// running (§8.3). No Electron here, so this tests on its own.

import { isIP } from "node:net";
import fs from "node:fs";
import path from "node:path";

import { HEARTBEAT_CLIENT_ID_PREFIX } from "../../shared/policy";
import { fullName, programFile, programIn, programOnPath, type Looking } from "./platform";
import { parseToml } from "./toml";

type JsonObject = Record<string, unknown>;

/** One thing the server wrote on stdout. */
export type Incoming =
  | { kind: "response" }
  | { kind: "serverRequest"; key: string; method: string }
  | { kind: "notification"; method: string }
  /** A line that is not a protocol message: something wrote where it must not. */
  | { kind: "notProtocol" };

const isObject = (value: unknown): value is JsonObject => typeof value === "object" && value !== null && !Array.isArray(value);

/** Reads a line the server wrote. */
export function classify(line: string): [Incoming, unknown] {
  let value: unknown;
  try {
    value = JSON.parse(line);
  } catch {
    return [{ kind: "notProtocol" }, undefined];
  }
  if (!isObject(value)) return [{ kind: "notProtocol" }, undefined];
  const method = typeof value.method === "string" ? value.method : undefined;
  const hasId = "id" in value;
  if (method !== undefined && hasId) return [{ kind: "serverRequest", key: JSON.stringify(value.id), method }, value];
  if (method !== undefined) return [{ kind: "notification", method }, value];
  if (hasId && ("result" in value || "error" in value)) return [{ kind: "response" }, value];
  return [{ kind: "notProtocol" }, value];
}

/** Keeps a scheduled heartbeat's automation update with the runner that owns the turn. */
export class HeartbeatTurns {
  private readonly turns = new Map<string, string>();

  observe(method: string, params: unknown): void {
    if (!isObject(params) || typeof params.threadId !== "string") return;
    if ((method === "item/started" || method === "item/completed") && isObject(params.item)
      && params.item.type === "userMessage" && typeof params.turnId === "string"
      && typeof params.item.clientId === "string" && params.item.clientId.startsWith(HEARTBEAT_CLIENT_ID_PREFIX)) {
      this.turns.set(params.threadId, params.turnId);
    } else if (method === "turn/completed" && isObject(params.turn)
      && params.turn.id === this.turns.get(params.threadId)) {
      this.turns.delete(params.threadId);
    }
  }

  withholds(message: unknown): boolean {
    if (!isObject(message) || message.method !== "item/tool/call" || !isObject(message.params)) return false;
    const { threadId, turnId, namespace, tool } = message.params;
    return tool === "automation_update" && (namespace === undefined || namespace === null || namespace === "codex_app")
      && typeof threadId === "string" && typeof turnId === "string" && this.turns.get(threadId) === turnId;
  }
}

/** The threads with a turn running, from the server's own notifications, and the marker that tells Night Shift about them (§8.3). */
export class BusyTracker {
  private readonly threads = new Set<string>();
  /** Threads the server called active: it says so to every client, also to one that does not follow the thread. */
  private readonly active = new Set<string>();

  /** Notes a notification. Returns true when the set of busy threads changed. */
  observe(method: string, params: unknown): boolean {
    const thread = isObject(params) && typeof params.threadId === "string" ? params.threadId : null;
    if (thread === null) return false;
    switch (method) {
      case "turn/started":
        if (this.threads.has(thread)) return false;
        this.threads.add(thread);
        return true;
      case "turn/completed":
      case "thread/closed":
        this.active.delete(thread);
        return this.threads.delete(thread);
      case "thread/status/changed":
        if (isObject(params) && isObject(params.status) && params.status.type === "active") this.active.add(thread);
        else this.active.delete(thread);
        return false;
      default:
        return false;
    }
  }

  /** Whether the thread works now, by what the server said last. */
  isWorking(thread: string): boolean {
    return this.threads.has(thread) || this.active.has(thread);
  }

  get isBusy(): boolean {
    return this.threads.size > 0;
  }

  /** The marker's contents: the busy threads, for a person reading the folder. */
  markerText(): string {
    return JSON.stringify({ threads: [...this.threads].sort() });
  }

  /** Writes the marker while a turn runs and removes it when none does. */
  syncMarker(marker: string): void {
    if (this.isBusy) {
      fs.mkdirSync(path.dirname(marker), { recursive: true });
      fs.writeFileSync(marker, this.markerText());
    } else {
      fs.rmSync(marker, { force: true });
    }
  }
}

/** The user's home folder, by `ragon`'s rule (`ragon_node_locator::home_dir`): the profile folder on
 *  Windows, where a `HOME` a shell set may name another one; `HOME` elsewhere. */
export function userHome(env: NodeJS.ProcessEnv = process.env, platform: NodeJS.Platform = process.platform): string | null {
  return (platform === "win32" ? env.USERPROFILE || env.HOME : env.HOME || env.USERPROFILE) || null;
}

/** On Windows the folder that `HOME` names beside another profile folder: `ragon` kept its files there before it went
 *  by the profile folder (`ragon_airgapped::old_home_dir`). They stay there; what they hold back still counts. */
export function oldHome(env: NodeJS.ProcessEnv = process.env, platform: NodeJS.Platform = process.platform): string | null {
  if (platform !== "win32" || !env.HOME || !env.USERPROFILE) return null;
  const spelled = (folder: string) => folder.replaceAll("/", "\\").replace(/\\+$/, "").toLowerCase();
  const real = (folder: string) => {
    try {
      return fs.realpathSync.native(folder);
    } catch {
      return spelled(folder);
    }
  };
  const same = spelled(env.HOME) === spelled(env.USERPROFILE) || real(env.HOME) === real(env.USERPROFILE);
  return same ? null : env.HOME;
}

/** In `ragon`'s home folder: the old home folder the user was told of, by the launcher or here (`OLD_HOME_MARKER`). */
const OLD_HOME_MARKER = ".old-home-told";

/** What to say once of the files left in `oldHome`, or null: there are none, it was said, or `CODEX_HOME` was chosen. */
export function oldHomeNotice(env: NodeJS.ProcessEnv = process.env, platform: NodeJS.Platform = process.platform): { message: string; detail: string; told: () => void } | null {
  const old = oldHome(env, platform);
  const home = codexHome(env, platform);
  if (!old || !home || env.CODEX_HOME) return null;
  const marker = path.join(home, OLD_HOME_MARKER);
  try {
    if (fs.readFileSync(marker, "utf8").trim() === old) return null;
  } catch {
    // Not said yet.
  }
  const data = path.join(old, ".ragon");
  const left = [data, path.join(old, ".config", "dreamference", "config.toml")].filter((file) => fs.existsSync(file));
  if (left.length === 0) return null;
  return {
    message: "Your earlier Ragon files are in another folder",
    detail: `On Windows Ragon now keeps its files in ${home}, not in the folder that HOME names. Your earlier files are still in ${left.join(" and ")}: nothing was copied, moved or deleted, so sign-in, threads and settings start anew.`
      + (left.includes(data) ? ` To go on with them, set the CODEX_HOME environment variable to ${data} and restart Ragon.` : "")
      + ' An air gap or "no network" set there still holds.',
    told: () => {
      try {
        // Not into a folder that is not there: `ragon` makes it, and copies what it finds of Codex then.
        if (fs.existsSync(home)) fs.writeFileSync(marker, old);
      } catch {
        // Said again at the next start.
      }
    },
  };
}

/** `ragon`'s home folder: `$CODEX_HOME`, else `.ragon` in the user's home. */
export function codexHome(env: NodeJS.ProcessEnv = process.env, platform: NodeJS.Platform = process.platform): string | null {
  if (env.CODEX_HOME) return env.CODEX_HOME;
  const home = userHome(env, platform);
  return home ? path.join(home, ".ragon") : null;
}

/** `[features] remote_sessions = true` in the Ragon home's config; anything else is off. */
export function remoteSessionsEnabled(home: string | null): boolean {
  if (home === null) return false;
  try {
    const features = parseToml(fs.readFileSync(path.join(home, "config.toml"), "utf8")).features;
    return features !== null && typeof features === "object" && "remote_sessions" in features
      && features.remote_sessions === true;
  } catch {
    return false;
  }
}

/** Where the busy marker of the app-server with process id `pid` goes; Night Shift reads the folder (`NightShiftHost.busy_app_server_pids`). */
export function busyMarker(home: string, pid: number): string {
  return path.join(home, "night", "busy", String(pid));
}

/** The model the launcher's catalog names (`$CODEX_HOME/model_catalog.json`), which the window passes in every `thread/start` (§5). */
export function servedModel(home: string): string | null {
  try {
    const catalog = JSON.parse(fs.readFileSync(path.join(home, "model_catalog.json"), "utf8"));
    const first = catalog?.models?.[0];
    const name = first?.slug ?? first?.id;
    return typeof name === "string" ? name : null;
  } catch {
    return null;
  }
}

/** Reads the user's desktop feature switch and the launcher's local provider settings. */
export function approvalReviewConfig(home: string | null, requireLocal = false): boolean {
  if (!home) return false;
  try {
    const config = parseToml(fs.readFileSync(path.join(home, "config.toml"), "utf8")) as {
      features?: { approve_for_me?: unknown };
      model_provider?: unknown;
      model_providers?: { ragon?: { base_url?: string } };
    };
    if (config.features?.approve_for_me !== true) return false;
    if (!requireLocal) return true;
    const provider = new URL(config.model_providers?.ragon?.base_url ?? "");
    const catalog = JSON.parse(fs.readFileSync(path.join(home, "model_catalog.json"), "utf8"));
    const host = provider.hostname.replace(/^\[|\]$/g, "");
    const loopback = host === "localhost" || (isIP(host) === 4 && host.startsWith("127."))
      || (isIP(host) === 6 && host.startsWith("::") && Number(host.slice(2)) === 1);
    return config.model_provider === "ragon"
      && ["http:", "https:"].includes(provider.protocol)
      && loopback
      && catalog?.models?.length === 1
      && catalog.models[0]?.auto_review_model_override == null;
  } catch {
    return false;
  }
}

/** The Slower mode label the launcher leaves in `$CODEX_HOME/slower_mode.txt` for a node on an older Mac; null when absent. */
export function slowerMode(home: string): string | null {
  try {
    const text = fs.readFileSync(path.join(home, "slower_mode.txt"), "utf8").trim();
    return text || null;
  } catch {
    return null;
  }
}

/** Removes the label of an earlier start: the launcher writes (or removes) it again once it knows this node. */
export function clearSlowerMode(home: string): void {
  fs.rmSync(path.join(home, "slower_mode.txt"), { force: true });
}

const isFile = (file: string) => {
  try {
    return fs.statSync(file).isFile();
  } catch {
    return false;
  }
};

export interface FindRagonOptions extends Looking {
  /** Require a bundled binary under `resourcesPath` unless `RAGON_BIN` is explicitly set. */
  bundledOnly?: boolean;
}

/**
 * The `ragon` executable: `$RAGON_BIN`, that one or none, where it is set; else the one bundled beside the
 * app (`resourcesPath`, then the unpacked asar), then (unless `options.bundledOnly`) `ragon` on PATH, then `~/.local/bin/ragon`.
 * Never a bare `codex`: the launcher is what brings Ragon's model server, prompt and home (§4.3).
 * The answer is a full name (`programFile`), also for a relative setting: it is run in other folders than
 * this process's. A relative PATH entry names no folder of its own and is passed over, as in `programOnPath`.
 * Paths are read by the rules of `platform`, not of the computer this runs on.
 */
export function findRagon(
  resourcesPath: string | null,
  env: NodeJS.ProcessEnv = process.env,
  platform: NodeJS.Platform = process.platform,
  options: FindRagonOptions = {},
): string | null {
  const windows = platform === "win32";
  const rules = windows ? path.win32 : path.posix;
  const present = (place: string) => programFile(place, platform, { from: options.from, isFile: options.isFile ?? isFile });
  if (env.RAGON_BIN) {
    // The user's own choice: that program or none (`noRagon`).
    return present(env.RAGON_BIN);
  }
  // On Windows `ragon.exe`, and where install.ps1 puts it rather than ~/.local/bin (DESKTOP_PARITY Phase 3 item 12).
  const name = windows ? "ragon.exe" : "ragon";
  if (resourcesPath) {
    const bundled = present(rules.join(resourcesPath, name)) ?? present(rules.join(resourcesPath, "app.asar.unpacked", name));
    if (bundled) return bundled;
  }
  if (options.bundledOnly) return null;
  for (const dir of (env.PATH ?? env.Path ?? "").split(rules.delimiter).filter((folder) => rules.isAbsolute(folder))) {
    const candidate = present(rules.join(dir, name));
    if (candidate) return candidate;
  }
  const local = windows
    ? (env.RAGON_INSTALL_DIR || (env.LOCALAPPDATA ? rules.join(env.LOCALAPPDATA, "Programs", "Ragon", "bin") : null))
    : env.HOME ? rules.join(env.HOME, ".local", "bin") : null;
  return local ? present(rules.join(local, name)) : null;
}

/** Why there is no `ragon` (`findRagon`): the one the user named is not there, or `otherwise`. */
export function noRagon(otherwise = "ragon is not installed", env: NodeJS.ProcessEnv = process.env): string {
  return env.RAGON_BIN ? `RAGON_BIN names ${env.RAGON_BIN}, and there is no such program: correct it, or unset it to use the installed Ragon` : otherwise;
}

/** The air-gap level where there is no `ragon` to ask: nothing is installed, or the named one is missing, which counts as on. */
export function levelWithoutRagon(env: NodeJS.ProcessEnv = process.env): { level: "off"; source: string } {
  return { level: "off", source: env.RAGON_BIN ? `unknown (${noRagon("", env)})` : noRagon() };
}

/**
 * `ragon-admin` for the Scheduled view: `$RAGON_ADMIN`, then `onPath` (PATH), then
 * `~/.local/bin/ragon-admin`: an app opened from `ragon.desktop` or the Start Menu carries no shell
 * PATH, so the installer's own directory is looked in as `findRagon` does. A full name, as there.
 */
export function findAdminTool(
  env: NodeJS.ProcessEnv,
  onPath: (name: string) => string | null = programOnPath,
  platform: NodeJS.Platform = process.platform,
  looking: Looking = {},
): string | null {
  if (env.RAGON_ADMIN) return fullName(env.RAGON_ADMIN, platform, looking.from);
  const found = onPath("ragon-admin");
  if (found) return fullName(found, platform, looking.from);
  const rules = platform === "win32" ? path.win32 : path.posix;
  return env.HOME ? programIn(rules.join(env.HOME, ".local", "bin"), "ragon-admin", platform, { from: looking.from, isFile: looking.isFile ?? isFile }) : null;
}
