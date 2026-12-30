// Local environments (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.6, §7 question 3): a
// project's setup script, run when a worktree is created for it, and its actions, the buttons that
// start a dev server or the tests. Read from both `.codex/` and `.ragon/` in the project, so a
// repository shared with Codex users needs nothing extra; written only to `.ragon/` (the owner),
// So Ragon never puts a vendor-named folder in a project. The vendor's generated
// file is not documented; this reads the shape its documentation describes (a setup script with
// per-platform overrides, actions with a name, an icon and a script with per-platform overrides)
// under the obvious names, and writes Ragon's own. No Electron here.

import { randomUUID } from "node:crypto";
import fsp from "node:fs/promises";
import path from "node:path";

import { stringify } from "smol-toml";

import * as userFs from "./userfs";
import { parseToml } from "./toml";

export const ICONS = ["play", "test", "build", "debug", "terminal", "globe", "tool"] as const;
export type ActionIcon = (typeof ICONS)[number];

export interface Action {
  sourceIndex?: number;
  name: string;
  icon: ActionIcon;
  /** The script for this platform. */
  script: string;
}

export interface Environment {
  /** Where it was read from, relative to the project: `.ragon/environments/default.toml`. */
  file: string;
  /** `.ragon` or `.codex`. */
  folder: string;
  name: string;
  /** The setup script for this platform, "" for none. */
  setup: string;
  actions: Action[];
}

const FOLDERS = [".ragon", ".codex"];
// Forward slashes on every platform: the page shows these names and sends them back (path.join accepts them on Windows).
export const WRITE_FILE = path.posix.join(".ragon", "environments", "default.toml");

type Table = Record<string, unknown>;
const SCRIPT_KEYS = ["script", "command", "cmd", "run"] as const;
const PLATFORMS = ["linux", "darwin", "win32"] as const;
const isTable = (value: unknown): value is Table => typeof value === "object" && value !== null && !Array.isArray(value);

function platformKey(platform: NodeJS.Platform): string {
  return platform === "darwin" ? "macos" : platform === "win32" ? "windows" : "linux";
}

/** A script with per-platform overrides: `script` (or `command`), overridden by `linux`/`macos`/`windows`. */
function scriptOf(value: unknown, platform: NodeJS.Platform): string {
  if (typeof value === "string") return value;
  if (!isTable(value)) return "";
  const own = value[platformKey(platform)];
  if (typeof own === "string" && own.trim()) return own;
  if (isTable(own) && typeof own.script === "string") return own.script;
  for (const key of SCRIPT_KEYS) if (typeof value[key] === "string") return value[key] as string;
  return "";
}

function actionOf(entry: Table, script: string, sourceIndex: number, position: number): Action {
  const name = typeof entry.name === "string" && entry.name.trim() ? entry.name.trim() : `Action ${position + 1}`;
  const icon = ICONS.includes(entry.icon as ActionIcon) ? entry.icon as ActionIcon : "play";
  return { sourceIndex, name, icon, script };
}

/** One environment file's contents, in the shape above. */
export function readEnvironment(text: string, file: string, platform: NodeJS.Platform = process.platform): Environment {
  const data = parseToml(text) as Table;
  const folder = file.split(/[\\/]/)[0];
  const setup = scriptOf(data.setup ?? data.setup_script ?? data.setupScript, platform);
  const list = Array.isArray(data.actions) ? data.actions : [];
  const actions: Action[] = [];
  for (const [sourceIndex, entry] of list.entries()) {
    if (!isTable(entry)) continue;
    const script = scriptOf(entry, platform);
    if (script.trim()) actions.push(actionOf(entry, script, sourceIndex, actions.length));
  }
  const name = typeof data.name === "string" && data.name.trim() ? data.name.trim() : path.basename(file, ".toml");
  return { file, folder, name, setup, actions };
}

/** Every environment of `project`, `.ragon/` first; a file that does not parse is reported, not fatal. */
export async function environments(project: string, platform: NodeJS.Platform = process.platform): Promise<{ found: Environment[]; problems: string[] }> {
  const found: Environment[] = [];
  const problems: string[] = [];
  for (const folder of FOLDERS) {
    const candidates = [path.posix.join(folder, "environment.toml")];
    try {
      for (const entry of (await userFs.readdir(path.join(project, folder, "environments"))).sort((a, b) => a.name.localeCompare(b.name))) {
        if (entry.name.endsWith(".toml")) candidates.push(path.posix.join(folder, "environments", entry.name));
      }
    } catch (error) {
      if (error instanceof userFs.UserFsTimeout) throw error;
      // No environments folder.
    }
    for (const file of candidates) {
      const full = path.join(project, file);
      const stat = await userFs.statOrNull(full);
      if (!stat?.isFile() || stat.size > 256 * 1024) continue;
      try {
        found.push(readEnvironment(await userFs.readText(full), file, platform));
      } catch (error) {
        problems.push(`${file}: ${error instanceof Error ? error.message.split("\n")[0] : String(error)}`);
      }
    }
  }
  return { found, problems };
}

export interface EnvironmentEdit {
  file?: string;
  name: string;
  setup: string;
  actions: { sourceIndex?: number; name: string; icon: string; script: string }[];
}

const ENVIRONMENT_FILE = /^\.(ragon|codex)\/(?:environment\.toml|environments\/[^\x00-\x1f<>:"/\\|?*]*\.toml)$/;

function hasPlatformScripts(value: Table): boolean {
  return PLATFORMS.some((platform) => Object.hasOwn(value, platformKey(platform)));
}

function updateScript(value: Table, script: string, platform: NodeJS.Platform): void {
  if (!hasPlatformScripts(value)) {
    const key = SCRIPT_KEYS.find((key) => typeof value[key] === "string") ?? "script";
    value[key] = script;
    return;
  }
  const key = platformKey(platform);
  const own = value[key];
  // A blank override in table form suppresses a shared fallback.
  value[key] = isTable(own) ? { ...own, script } : script.trim() ? script : { script: "" };
}

function updateActions(document: Table, submitted: unknown, platform: NodeJS.Platform): void {
  const existing: unknown[] = Array.isArray(document.actions) ? document.actions : [];
  const edits = new Map<number, Table & { script: string }>();
  const additions: Table[] = [];
  for (const action of Array.isArray(submitted) ? submitted : []) {
    if (!isTable(action) || typeof action.script !== "string" || !action.script.trim()) continue;
    if (typeof action.sourceIndex === "number") {
      edits.set(action.sourceIndex, { ...action, script: action.script });
    } else {
      additions.push({
        name: typeof action.name === "string" && action.name.trim() ? action.name.trim().slice(0, 60) : "Action",
        icon: ICONS.includes(action.icon as ActionIcon) ? action.icon : "play",
        script: action.script.slice(0, 16 * 1024),
      });
    }
  }
  let visible = 0;
  const kept = existing.flatMap((entry, index) => {
    if (!isTable(entry)) return [entry];
    const script = scriptOf(entry, platform);
    if (!script.trim()) return [entry];
    const original = actionOf(entry, script, index, visible++);
    const action = edits.get(index);
    if (!action) {
      if (!hasPlatformScripts(entry) || !PLATFORMS.some((other) => platformKey(other) !== platformKey(platform) && scriptOf(entry, other).trim())) {
        return [];
      }
      updateScript(entry, "", platform);
      return [entry];
    }
    if (typeof action.name === "string" && action.name !== original.name) entry.name = action.name.trim().slice(0, 60) || "Action";
    if (action.icon !== original.icon) entry.icon = ICONS.includes(action.icon as ActionIcon) ? action.icon : "play";
    if (action.script !== script) updateScript(entry, action.script.slice(0, 16 * 1024), platform);
    return [entry];
  });
  const actions = [...kept, ...additions.slice(0, Math.max(0, 20 - edits.size))];
  if (existing.length || actions.length) document.actions = actions;
}

/** Writes the edited Ragon environment, or creates one when there is no Ragon source. */
export async function writeEnvironment(project: string, edit: unknown): Promise<string> {
  if (!isTable(edit)) throw new Error("an environment is an object");
  if (edit.file !== undefined && (typeof edit.file !== "string" || !edit.file.endsWith(".toml") || !ENVIRONMENT_FILE.test(edit.file))) {
    throw new Error("not a project environment file");
  }
  const file = typeof edit.file === "string" && edit.file.startsWith(".ragon/") ? edit.file : WRITE_FILE;
  const target = path.join(project, file);
  // The project's folders may be links: the file goes inside the project, and replaces a link rather than writing through it.
  for (let folder = path.dirname(file); folder !== "."; folder = path.dirname(folder)) {
    if ((await userFs.lstatOrNull(path.join(project, folder)))?.isSymbolicLink()) throw new Error(`${folder} is a link, not a folder of the project`);
  }

  const platform = process.platform;
  let document: Table = {};
  if (typeof edit.file === "string") {
    const source = path.join(project, edit.file);
    const stat = await userFs.lstatOrNull(source);
    if (!stat?.isFile() || stat.size > 256 * 1024) throw new Error("the edited environment is no longer available");
    document = parseToml(await userFs.readText(source));
  }
  document.name = typeof edit.name === "string" && edit.name.trim() ? edit.name.trim().slice(0, 100) : "Default";
  const setupKey = ["setup", "setup_script", "setupScript"].find((key) => document[key] !== undefined) ?? "setup";
  const previousSetup = document[setupKey];
  const setup = typeof edit.setup === "string" ? edit.setup : "";
  if (setup !== scriptOf(previousSetup, platform)) {
    const script = setup.trim() ? setup.slice(0, 64 * 1024) : "";
    if (isTable(previousSetup)) updateScript(previousSetup, script, platform);
    else document[setupKey] = { script };
  }
  updateActions(document, edit.actions, platform);
  await userFs.mkdir(path.dirname(target));
  const header = "# Ragon's local environment for this project (setup when a worktree is made; actions in the\n# app's top bar). Read by the Ragon desktop app; .codex/ environments are read too.\n";
  const partial = `${target}.${process.pid}.${randomUUID()}.tmp`;
  try {
    await fsp.writeFile(partial, header + stringify(document) + "\n", { flag: "wx" });
    await fsp.rename(partial, target);
  } catch (error) {
    await fsp.rm(partial, { force: true });
    throw error;
  }
  return file;
}
