// The window's own preferences (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §1.6, §2.15): what
// the Codex app keeps beside the agent's settings rather than in them, such as what Enter does or
// whether a follow-up steers the running turn. One JSON file under the app's data folder, every key
// and value checked against the schema the page is built with (desktop/ui/src/prefs.json), so the
// page can neither invent a key nor store something of the wrong shape. Agent settings stay in
// `~/.ragon/config.toml`, written by the server (`config/value/write`). No Electron here.

import { isUtf8 } from "node:buffer";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { isDeepStrictEqual } from "node:util";

import schemaFile from "../../ui/src/prefs.json";

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };

export interface PrefSpec {
  default: Json;
  /** The value when the stored one is not valid or the file is damaged, where that is not the default. */
  unreadable?: Json;
  enum?: string[];
  type?: "string" | "number" | "boolean" | "strings" | "object" | "list";
  nullable?: boolean;
}

export const SCHEMA: Record<string, PrefSpec> = (schemaFile as { keys: Record<string, PrefSpec> }).keys;

/** The largest file this keeps; a preference is a setting, not a store. */
export const MAX_BYTES = 256 * 1024;

const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** Why `value` is not a valid `key`, or null when it is. */
export function invalid(key: string, value: unknown, schema: Record<string, PrefSpec> = SCHEMA): string | null {
  const spec = Object.prototype.hasOwnProperty.call(schema, key) ? schema[key] : undefined;
  if (!spec) return `there is no preference named ${key}`;
  if (value === null) return spec.nullable || spec.default === null ? null : `${key} cannot be empty`;
  if (spec.enum) return typeof value === "string" && spec.enum.includes(value) ? null : `${key} must be one of ${spec.enum.join(", ")}`;
  switch (spec.type) {
    case "string":
      return typeof value === "string" && value.length <= 4096 ? null : `${key} must be a string`;
    case "number":
      return typeof value === "number" && Number.isFinite(value) ? null : `${key} must be a number`;
    case "boolean":
      return typeof value === "boolean" ? null : `${key} must be true or false`;
    case "strings":
      return Array.isArray(value) && value.length <= 500 && value.every((item) => typeof item === "string" && item.length <= 4096)
        ? null
        : `${key} must be a list of strings`;
    case "object":
      return isPlainObject(value) ? null : `${key} must be an object`;
    case "list":
      return Array.isArray(value) && value.length <= 500 ? null : `${key} must be a list`;
    default:
      return `${key} has no type in the schema`;
  }
}

const unreadable = (spec: PrefSpec): Json => (spec.unreadable === undefined ? spec.default : spec.unreadable);

/**
 * The defaults, overlaid with whatever valid values `stored` holds. A key with a wrong value, and every
 * key when `stored` is no object, takes its `unreadable` value; so does a missing key of a `damaged` file,
 * which may have lost it. A key the schema lacks is ignored.
 */
export function withDefaults(stored: unknown, schema: Record<string, PrefSpec> = SCHEMA, damaged = false): Record<string, Json> {
  const result: Record<string, Json> = {};
  const readable = isPlainObject(stored);
  for (const [key, spec] of Object.entries(schema)) result[key] = readable && !damaged ? spec.default : unreadable(spec);
  if (readable) {
    for (const [key, value] of Object.entries(stored)) {
      if (invalid(key, value, schema) === null) result[key] = value as Json;
      else if (Object.prototype.hasOwnProperty.call(schema, key)) result[key] = unreadable(schema[key]);
    }
  }
  return result;
}

/** The preferences file: read whole, written whole (to a temporary file, then renamed). */
export class Prefs {
  private readonly file: string;
  private readonly schema: Record<string, PrefSpec>;
  private recoveredDamagedPrefs = false;

  constructor(folder: string, schema: Record<string, PrefSpec> = SCHEMA) {
    this.file = path.join(folder, "prefs.json");
    this.schema = schema;
  }

  private load(): { stored: Record<string, unknown> | null; damaged: boolean } {
    try {
      const bytes = fs.readFileSync(this.file);
      const text = new TextDecoder("utf-8").decode(bytes);
      const parsed: unknown = text.length <= MAX_BYTES ? JSON.parse(text) : null;
      if (this.schema === SCHEMA && isPlainObject(parsed) &&
          parsed.gettingStarted === "done" && !Object.hasOwn(parsed, "firstStepsHidden")) {
        parsed.firstStepsHidden = true;
      }
      return { stored: isPlainObject(parsed) ? parsed : null, damaged: !isPlainObject(parsed) || !isUtf8(bytes) };
    } catch (error) {
      const missing = (error as NodeJS.ErrnoException).code === "ENOENT";
      return { stored: missing ? {} : null, damaged: !missing };
    }
  }

  read(): Record<string, Json> {
    const { stored, damaged } = this.load();
    return withDefaults(stored, this.schema, damaged);
  }

  /** Protections for automatic deletion must come from readable saved preferences. */
  readWorktreeProtection(): {
    pinnedThreads: string[];
    permanentWorktrees: string[];
    worktreeThreads: Record<string, { checkout: string; [key: string]: Json }>;
  } | null {
    const { stored, damaged } = this.load();
    if (damaged || this.recoveredDamagedPrefs || !stored) return null;
    const { pinnedThreads = [], permanentWorktrees = [], worktreeThreads = {} } = stored;
    if (invalid("pinnedThreads", pinnedThreads, this.schema) ||
        invalid("permanentWorktrees", permanentWorktrees, this.schema) ||
        !isPlainObject(worktreeThreads) ||
        Object.values(worktreeThreads).some((link) => !isPlainObject(link) || typeof link.checkout !== "string")) return null;
    return {
      pinnedThreads: pinnedThreads as string[],
      permanentWorktrees: permanentWorktrees as string[],
      worktreeThreads: worktreeThreads as Record<string, { checkout: string; [key: string]: Json }>,
    };
  }

  /** Only a stored choice can authorize creating or deleting earlier-question copies. */
  recallChoice(): boolean | null {
    const choice = this.load().stored?.recallQuestions;
    return typeof choice === "boolean" ? choice : null;
  }

  /**
   * A window sends every link it knows. A chat it did not change keeps its stored link, which another window or
   * the clean-up may have written since, and one that last saw the chat on its old side cannot undo a completed handoff.
   */
  writeFromWindow(values: Record<string, unknown>, previousLinks?: Record<string, unknown>) {
    if (!isPlainObject(values?.worktreeThreads)) return this.write(values);
    const links = { ...values.worktreeThreads };
    const stored = this.readWorktreeProtection()?.worktreeThreads;
    for (const thread of stored && previousLinks ? new Set([...Object.keys(stored), ...Object.keys(links)]) : []) {
      if (!isDeepStrictEqual(links[thread], previousLinks![thread])) continue;
      if (Object.hasOwn(stored!, thread)) links[thread] = stored![thread];
      else delete links[thread];
    }
    for (const [thread, current] of Object.entries(stored ?? {})) {
      if (current.handedOff && !isDeepStrictEqual(current, previousLinks?.[thread])) links[thread] = current;
    }
    return this.write({ ...values, worktreeThreads: links });
  }

  /** Writes `values` over the current preferences; refuses the whole write if any key or value is wrong. */
  write(values: unknown): Record<string, Json> {
    if (!isPlainObject(values)) throw new Error("preferences must be an object");
    for (const [key, value] of Object.entries(values)) {
      const reason = invalid(key, value, this.schema);
      if (reason) throw new Error(reason);
    }
    const { stored, damaged } = this.load();
    const next = { ...withDefaults(stored, this.schema, damaged), ...(values as Record<string, Json>) };
    const saved = { ...next };
    if (typeof stored?.recallQuestions !== "boolean" && !Object.hasOwn(values, "recallQuestions")) delete saved.recallQuestions;
    const text = JSON.stringify(saved, null, 2);
    if (text.length > MAX_BYTES) throw new Error("the preferences would be too large");
    fs.mkdirSync(path.dirname(this.file), { recursive: true, mode: 0o700 });
    if (damaged) {
      // A routine save may recover the file with defaults. The old pins are still unknown to this app.
      this.recoveredDamagedPrefs = true;
      fs.copyFileSync(this.file, `${this.file}.${randomUUID()}.bak`, fs.constants.COPYFILE_EXCL);
    }
    const temporary = `${this.file}.${process.pid}.tmp`;
    fs.writeFileSync(temporary, text, { mode: 0o600, flush: true });
    fs.renameSync(temporary, this.file);
    return next;
  }
}
