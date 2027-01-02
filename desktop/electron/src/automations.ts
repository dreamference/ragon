// The desktop main process's automations bridge (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §3.1–§3.3,
// §4.1, §5, §6.3): forwards `/api/automations` calls to this machine's `ragon web` when it is
// serving automations (waking the node's scheduler immediately), and otherwise applies the same
// store rules directly under `$CODEX_HOME/automations/` and `$CODEX_HOME/ragon-automations/` so a
// Linux client running `ragon-automations.service` without `ragon web` works identically.

import { spawn, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import type http from "node:http";
import https from "node:https";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import type { TLSSocket } from "node:tls";
import { stringify as stringifyToml } from "smol-toml";
import { execTimed, ONLY_READS } from "../../shared/server";
import { requirementsFileFault } from "./ask";
import { makeFolderSync, replaceFileSync } from "./durable";
import { command } from "./platform";
import { parseToml } from "./toml";

export type AutomationHttpMethod = "GET" | "POST" | "PATCH" | "DELETE";

const LOGIN_CODE_LIFETIME_SECS = 60;
const MAX_ID_LEN = 128;
const MAX_SLUG_LEN = 121;
const MAX_STANDALONE_PROMPT_CHARS = 32_000;
const HEARTBEAT_ENVELOPE_LIMIT = 3_600;
const HEARTBEAT_SAMPLE_TIME_ISO = "2026-12-31T23:59:59.999999999+00:00";
const MAX_PROJECTS = 10;
const MAX_ACTIVE_STANDALONE = 50;
const MAX_ACTIVE_HEARTBEATS = 20;

const KNOWN_FILE_KEYS = new Set([
  "version",
  "id",
  "kind",
  "name",
  "prompt",
  "status",
  "rrule",
  "cwds",
  "model",
  "reasoning_effort",
  "target_thread_id",
  "destination",
  "created_at",
  "updated_at",
]);

const FORBIDDEN_PERMISSION_KEYS = new Set([
  "sandbox",
  "sandboxMode",
  "sandbox_mode",
  "sandboxPolicy",
  "sandbox_policy",
  "approvalPolicy",
  "approval_policy",
  "permissions",
  "approvalsReviewer",
  "approvals_reviewer",
]);

const ALLOWED_SIDECAR_KEYS = new Set([
  "node",
  "run_in",
  "catch_up",
  "catch_up_hours",
  "notify",
  "max_minutes",
]);

type JsonObject = Record<string, unknown>;

const isObject = (value: unknown): value is JsonObject =>
  typeof value === "object" && value !== null && !Array.isArray(value);

function validateId(id: string): string | null {
  if (!id || id.length > MAX_ID_LEN) return "invalid automation id: must be 1 to 128 characters";
  if (id === "runs" || id === "reports") return "that id is a route name";
  if (!/^[A-Za-z0-9_-]+$/.test(id)) return "invalid automation id: only ASCII letters, digits, '-' and '_' are allowed";
  return null;
}

function makeAutomationId(name: string): string {
  let slug = "";
  let prevDash = false;
  for (const ch of name) {
    if (/^[A-Za-z0-9]$/.test(ch)) {
      slug += ch.toLowerCase();
      prevDash = false;
    } else if (slug.length > 0 && !prevDash) {
      slug += "-";
      prevDash = true;
    }
    if (slug.length >= MAX_SLUG_LEN) break;
  }
  slug = slug.replace(/-+$/g, "") || "automation";
  return `${slug}-${crypto.randomBytes(3).toString("hex")}`;
}

function isLeapYear(year: number): boolean {
  return (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
}

function daysInMonth(year: number, month: number): number {
  if (month === 2) return isLeapYear(year) ? 29 : 28;
  if ([4, 6, 9, 11].includes(month)) return 30;
  if ([1, 3, 5, 7, 8, 10, 12].includes(month)) return 31;
  return 0;
}

function validateUntilValue(val: string): boolean {
  const up = val.toUpperCase();
  const validYmd = (ymd: string): boolean => {
    if (!/^\d{8}$/.test(ymd)) return false;
    const year = Number(ymd.slice(0, 4));
    const month = Number(ymd.slice(4, 6));
    const day = Number(ymd.slice(6, 8));
    const dim = daysInMonth(year, month);
    return dim > 0 && day >= 1 && day <= dim;
  };
  if (up.length === 8) return validYmd(up);
  const stripped = up.endsWith("Z") ? up.slice(0, -1) : up;
  if (stripped.length !== 15 || stripped[8] !== "T") return false;
  if (!validYmd(stripped.slice(0, 8))) return false;
  const hms = stripped.slice(9, 15);
  if (!/^\d{6}$/.test(hms)) return false;
  const hour = Number(hms.slice(0, 2));
  const minute = Number(hms.slice(2, 4));
  const second = Number(hms.slice(4, 6));
  return hour <= 23 && minute <= 59 && second <= 59;
}

function normalizeNewRrule(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.startsWith("RRULE:") || trimmed.startsWith("rrule:")) {
    return `RRULE:${trimmed.slice(6).trim()}`;
  }
  return `RRULE:${trimmed}`;
}

function preserveRrulePrefix(existing: string, updated: string): string {
  const existingTrimmed = existing.trimStart();
  const existingHasPrefix = existingTrimmed.startsWith("RRULE:") || existingTrimmed.startsWith("rrule:");
  const updatedTrimmed = updated.trim();
  const bare =
    updatedTrimmed.startsWith("RRULE:") || updatedTrimmed.startsWith("rrule:")
      ? updatedTrimmed.slice(6).trim()
      : updatedTrimmed;
  return existingHasPrefix ? `RRULE:${bare}` : bare;
}

export function validateRrule(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return "invalid RRULE: empty rule";
  if (trimmed.includes("\n") || trimmed.includes("\r")) return `invalid RRULE: ${raw}`;
  const body =
    trimmed.startsWith("RRULE:") || trimmed.startsWith("rrule:")
      ? trimmed.slice(6).trim()
      : trimmed;
  if (!body) return `invalid RRULE: ${raw}`;

  let freq: string | null = null;
  let hasCount = false;
  let hasUntil = false;
  let hasByDayOrdinal = false;
  let hasByMonthDay = false;
  const seenKeys = new Set<string>();

  for (const part of body.split(";")) {
    if (!part) return `invalid RRULE: empty rule part in \`${raw}\``;
    const eq = part.indexOf("=");
    if (eq <= 0 || eq === part.length - 1) return `invalid RRULE: malformed part \`${part}\``;
    const key = part.slice(0, eq).trim().toUpperCase();
    const val = part.slice(eq + 1).trim();
    if (!key || !val) return `invalid RRULE: malformed part \`${part}\``;
    if (seenKeys.has(key)) return `invalid RRULE: duplicate key \`${key}\``;
    seenKeys.add(key);

    if (key === "FREQ") {
      const upperVal = val.toUpperCase();
      if (!["MINUTELY", "HOURLY", "DAILY", "WEEKLY", "MONTHLY", "YEARLY"].includes(upperVal)) {
        return `invalid RRULE: unsupported FREQ \`${val}\``;
      }
      freq = upperVal;
    } else if (key === "INTERVAL") {
      if (!/^\d+$/.test(val)) return `invalid RRULE: invalid INTERVAL \`${val}\``;
      const n = Number(val);
      if (!Number.isInteger(n) || n < 1 || n > 0xffff_ffff) return "invalid RRULE: INTERVAL must be a positive integer";
    } else if (key === "COUNT") {
      if (!/^\d+$/.test(val)) return `invalid RRULE: invalid COUNT \`${val}\``;
      const n = Number(val);
      if (!Number.isInteger(n) || n < 1 || n > 0xffff_ffff) return "invalid RRULE: COUNT must be a positive integer";
      hasCount = true;
    } else if (key === "UNTIL") {
      if (!validateUntilValue(val)) return `invalid RRULE: invalid UNTIL \`${val}\``;
      hasUntil = true;
    } else if (key === "WKST") {
      if (!["MO", "TU", "WE", "TH", "FR", "SA", "SU"].includes(val.toUpperCase())) {
        return `invalid RRULE: invalid WKST \`${val}\``;
      }
    } else if (key === "BYDAY") {
      for (const rawItem of val.split(",")) {
        const item = rawItem.trim();
        if (item.length < 2 || !/^[\x20-\x7e]+$/.test(item)) {
          return `invalid RRULE: BYDAY \`${rawItem}\` must use MO,TU,WE,TH,FR,SA,SU`;
        }
        const up = item.toUpperCase();
        const ord = up.slice(0, -2);
        const day = up.slice(-2);
        if (!["MO", "TU", "WE", "TH", "FR", "SA", "SU"].includes(day)) {
          return `invalid RRULE: BYDAY \`${rawItem}\` must use MO,TU,WE,TH,FR,SA,SU`;
        }
        if (ord !== "") {
          if (!/^[+-]?\d+$/.test(ord)) return `invalid RRULE: BYDAY \`${rawItem}\` must use MO,TU,WE,TH,FR,SA,SU`;
          const n = Number(ord);
          if (!Number.isInteger(n) || n === 0 || n < -53 || n > 53) return `invalid RRULE: BYDAY ordinal \`${ord}\` out of range`;
          hasByDayOrdinal = true;
        }
      }
    } else if (key === "BYSECOND" || key === "BYMINUTE") {
      for (const item of val.split(",")) {
        if (!/^\d+$/.test(item)) return `invalid RRULE: invalid ${key} value \`${item}\``;
        const n = Number(item);
        if (!Number.isInteger(n) || n < 0 || n > 59) return `invalid RRULE: ${key} \`${item}\` out of range 0..=59`;
      }
    } else if (key === "BYHOUR") {
      for (const item of val.split(",")) {
        if (!/^\d+$/.test(item)) return `invalid RRULE: invalid BYHOUR value \`${item}\``;
        const n = Number(item);
        if (!Number.isInteger(n) || n < 0 || n > 23) return `invalid RRULE: BYHOUR \`${item}\` out of range 0..=23`;
      }
    } else if (key === "BYMONTH") {
      for (const item of val.split(",")) {
        if (!/^\d+$/.test(item)) return `invalid RRULE: invalid BYMONTH value \`${item}\``;
        const n = Number(item);
        if (!Number.isInteger(n) || n < 1 || n > 12) return `invalid RRULE: BYMONTH \`${item}\` out of range 1..=12`;
      }
    } else if (key === "BYMONTHDAY") {
      for (const item of val.split(",")) {
        if (!/^[+-]?\d+$/.test(item)) return `invalid RRULE: invalid BYMONTHDAY value \`${item}\``;
        const n = Number(item);
        if (!Number.isInteger(n) || n === 0 || n < -31 || n > 31) return `invalid RRULE: BYMONTHDAY \`${item}\` out of range`;
      }
      hasByMonthDay = true;
    } else if (key === "BYSETPOS") {
      for (const item of val.split(",")) {
        if (!/^[+-]?\d+$/.test(item)) return `invalid RRULE: invalid BYSETPOS value \`${item}\``;
        const n = Number(item);
        if (!Number.isInteger(n) || n === 0 || n < -366 || n > 366) return `invalid RRULE: BYSETPOS \`${item}\` out of range`;
      }
    } else {
      return `invalid RRULE: unknown part \`${key}\``;
    }
  }
  if (!freq) return `invalid RRULE: missing FREQ in \`${raw}\``;
  if (hasCount && hasUntil) return "invalid RRULE: COUNT and UNTIL must not both appear";
  if (freq !== "MONTHLY" && freq !== "YEARLY" && hasByDayOrdinal) {
    return "invalid RRULE: BYDAY numeric ordinals are only valid with FREQ=MONTHLY or FREQ=YEARLY";
  }
  if (freq === "WEEKLY" && hasByMonthDay) {
    return "invalid RRULE: BYMONTHDAY is not valid with FREQ=WEEKLY";
  }
  return null;
}

function validateHeartbeatPrompt(id: string, prompt: string): string | null {
  const envelope = `<heartbeat>\n  <automation_id>${id}</automation_id>\n  <current_time_iso>${HEARTBEAT_SAMPLE_TIME_ISO}</current_time_iso>\n  <instructions>\n${prompt}\n  </instructions>\n</heartbeat>\n`;
  const byteLen = Buffer.byteLength(envelope, "utf8");
  const lineCount = envelope.slice(0, -1).split("\n").length;
  const cost = byteLen + lineCount * 6 + 64;
  if (cost > HEARTBEAT_ENVELOPE_LIMIT) {
    return `validation error: heartbeat envelope size ${cost} exceeds limit ${HEARTBEAT_ENVELOPE_LIMIT}`;
  }
  return null;
}

function filterExtraValue(value: unknown): unknown {
  if (value === null || value === undefined) return undefined;
  if (typeof value === "boolean" || typeof value === "string") return value;
  if (typeof value === "number") return Number.isFinite(value) ? value : undefined;
  if (Array.isArray(value)) {
    const out: unknown[] = [];
    for (const item of value) {
      if (isObject(item)) {
        const cleaned = filterExtraTable(item);
        if (Object.keys(cleaned).length > 0 || Object.keys(item).length === 0) out.push(cleaned);
      } else {
        const cleaned = filterExtraValue(item);
        if (cleaned !== undefined) out.push(cleaned);
      }
    }
    return out;
  }
  if (isObject(value)) {
    return filterExtraTable(value);
  }
  return undefined;
}

function filterExtraTable(rawExtra: unknown): JsonObject {
  if (!isObject(rawExtra)) return {};
  const out: JsonObject = {};
  for (const [key, val] of Object.entries(rawExtra)) {
    if (KNOWN_FILE_KEYS.has(key) || FORBIDDEN_PERMISSION_KEYS.has(key) || key === "extra" || key === "sidecar") {
      continue;
    }
    const cleaned = filterExtraValue(val);
    if (cleaned === undefined) continue;
    if (isObject(cleaned) && Object.keys(cleaned).length === 0 && isObject(val) && Object.keys(val).length > 0) {
      continue;
    }
    out[key] = cleaned;
  }
  return out;
}

function privateDir(dir: string): void {
  makeFolderSync(dir, 0o700);
}

function atomicWrite(target: string, text: string): void {
  privateDir(path.dirname(target));
  replaceFileSync(target, text, { mode: 0o600 });
}

const PYTHON_FLOCK_SCRIPT = [
  "import fcntl, sys, time",
  "deadline = time.monotonic() + float(sys.argv[1])",
  "while True:",
  "    try:",
  "        fcntl.flock(3, fcntl.LOCK_EX | fcntl.LOCK_NB)",
  "        sys.exit(0)",
  "    except BlockingIOError:",
  "        if time.monotonic() >= deadline:",
  "            sys.exit(75)",
  "        time.sleep(0.02)",
].join("\n");

const PERL_FLOCK_SCRIPT =
  'use Fcntl qw(:flock); use Time::HiRes qw(time sleep); open(my $fh, "<&=", 3) or exit 2; my $d = time() + $ARGV[0]; while (1) { exit 0 if flock($fh, LOCK_EX | LOCK_NB); exit 75 if time() >= $d; sleep(0.02); }';

export interface StoreLockTestOptions {
  timeoutMs?: number;
  commands?: Array<[string, string[]]>;
}

let storeLockTestOptions: StoreLockTestOptions | null = null;

/** Overrides store lock timeout or candidate helpers in Vitest tests; pass `null` to restore defaults. */
export function setStoreLockOptionsForTests(options: StoreLockTestOptions | null): void {
  storeLockTestOptions = options;
}

function posixLockCommands(): Array<[string, string[]]> {
  if (storeLockTestOptions?.commands) return storeLockTestOptions.commands;
  const timeoutMs = storeLockTestOptions?.timeoutMs ?? 5_000;
  const timeoutSec = Math.max(0.05, timeoutMs / 1_000);
  const timeoutArg = String(timeoutSec);
  const candidates: Array<[string, string[]]> = [];
  if (Number.isInteger(timeoutSec) && timeoutSec >= 1) {
    candidates.push(["flock", ["-x", "-w", String(timeoutSec), "3"]]);
  }
  candidates.push(["python3", ["-c", PYTHON_FLOCK_SCRIPT, timeoutArg]]);
  if (process.platform === "linux") {
    candidates.push(["/usr/bin/python3", ["-c", PYTHON_FLOCK_SCRIPT, timeoutArg]]);
  } else {
    candidates.push(
      ["/opt/homebrew/bin/python3", ["-c", PYTHON_FLOCK_SCRIPT, timeoutArg]],
      ["/usr/local/bin/python3", ["-c", PYTHON_FLOCK_SCRIPT, timeoutArg]],
    );
  }
  candidates.push(
    ["perl", ["-e", PERL_FLOCK_SCRIPT, timeoutArg]],
    ["/usr/bin/perl", ["-e", PERL_FLOCK_SCRIPT, timeoutArg]],
  );
  return candidates;
}

/**
 * Acquires an exclusive `flock(LOCK_EX)` on `$CODEX_HOME/ragon-automations/.lock` (§3.1), matching
 * `ragon_automations::AutomationStore::acquire_lock` on Linux and macOS. Because `flock(2)` locks
 * the kernel open file description, acquiring `LOCK_EX` on inherited fd 3 leaves `fd` locked in
 * this process until closed, failing closed (503) if the lock times out or cannot be acquired.
 */
function openStoreLockFd(codexHome: string): number {
  if (process.platform === "win32") {
    throw new HttpStatusError(503, "Local automation edits need ragon web on Windows to lock the store.");
  }
  const sidecars = path.join(codexHome, "ragon-automations");
  privateDir(sidecars);
  const lockPath = path.join(sidecars, ".lock");
  return fs.openSync(lockPath, fs.constants.O_CREAT | fs.constants.O_RDWR, 0o600);
}

function withStoreLock<T>(codexHome: string, alreadyLocked: boolean, fn: () => T): T {
  if (alreadyLocked) return fn();
  const fd = openStoreLockFd(codexHome);
  try {
    let locked = false;
    for (const [cmd, args] of posixLockCommands()) {
      const res = spawnSync(cmd, args, {
        stdio: ["ignore", "ignore", "ignore", fd],
      });
      if (res.error) {
        const code = (res.error as NodeJS.ErrnoException).code;
        if (code === "ENOENT" || code === "EACCES") continue;
        throw new HttpStatusError(503, "automations store lock failed");
      }
      if (res.status === 0) {
        locked = true;
        break;
      }
      if ((cmd === "flock" && res.status === 1) || res.status === 75) {
        throw new HttpStatusError(503, "automations store lock timed out");
      }
    }
    if (!locked) {
      throw new HttpStatusError(503, "automations store lock unavailable");
    }
    return fn();
  } finally {
    try {
      fs.closeSync(fd);
    } catch {
      // Ignore close race.
    }
  }
}

function runLockCommandAsync(cmd: string, args: string[], fd: number): Promise<"locked" | "missing" | "timed_out" | "failed"> {
  return new Promise((resolve) => {
    const child = spawn(cmd, args, {
      stdio: ["ignore", "ignore", "ignore", fd],
    });
    let settled = false;
    child.on("error", (err: NodeJS.ErrnoException) => {
      if (settled) return;
      settled = true;
      if (err.code === "ENOENT" || err.code === "EACCES") resolve("missing");
      else resolve("failed");
    });
    child.on("close", (code) => {
      if (settled) return;
      settled = true;
      if (code === 0) resolve("locked");
      else if ((cmd === "flock" && code === 1) || code === 75) resolve("timed_out");
      else resolve("missing");
    });
  });
}

async function withStoreLockAsync<T>(codexHome: string, fn: () => T): Promise<T> {
  const fd = openStoreLockFd(codexHome);
  try {
    let locked = false;
    for (const [cmd, args] of posixLockCommands()) {
      const outcome = await runLockCommandAsync(cmd, args, fd);
      if (outcome === "locked") {
        locked = true;
        break;
      }
      if (outcome === "timed_out") {
        throw new HttpStatusError(503, "automations store lock timed out");
      }
      if (outcome === "failed") {
        throw new HttpStatusError(503, "automations store lock failed");
      }
    }
    if (!locked) {
      throw new HttpStatusError(503, "automations store lock unavailable");
    }
    return fn();
  } finally {
    try {
      fs.closeSync(fd);
    } catch {
      // Ignore close race.
    }
  }
}

function formatTomlScalarOrValue(key: string, value: unknown): string {
  return stringifyToml({ [key]: value }).trimEnd();
}

/** The line after the array that starts at `lines[index]` (its value begins at `column` of the trimmed line): brackets inside strings and comments do not count. */
function arrayEnd(lines: string[], index: number, column: number): number {
  let depth = 0;
  let quote: string | null = null;
  for (let at = index; at < lines.length; at += 1) {
    const text = at === index ? lines[at].trim().slice(column) : lines[at];
    for (let i = 0; i < text.length; i += 1) {
      const ch = text[i];
      if (quote) {
        if (quote === '"' && ch === "\\") i += 1;
        else if (ch === quote) quote = null;
      } else if (ch === '"' || ch === "'") quote = ch;
      else if (ch === "#") break;
      else if (ch === "[") depth += 1;
      else if (ch === "]" && --depth === 0) return at + 1;
    }
    quote = null;
  }
  return lines.length;
}

const TOML_KEY = String.raw`(?:"(?:[^"\\]|\\.)*"|'[^']*'|[A-Za-z0-9_-]+)`;
const TOML_KEY_LINE = new RegExp(String.raw`^(${TOML_KEY})((?:\s*\.\s*${TOML_KEY})*)\s*=`);

/** The name a key written bare or in quotes stands for; null for one that cannot be read. */
function tomlKeyName(written: string): string | null {
  if (written.startsWith("'")) return written.slice(1, -1);
  if (!written.startsWith('"')) return written;
  try {
    // TOML's escapes are JSON's and the eight-digit one.
    return JSON.parse(written.replace(/\\(?:U([0-9A-Fa-f]{8})|.)/g, (all, hex?: string) => (hex ? String.fromCodePoint(parseInt(hex, 16)) : all))) as string;
  } catch {
    return null;
  }
}

/**
 * Updates only the top-level keys present in `updates` inside `rawToml`, and takes out those in `removals`, bare or
 * quoted; comments, blank lines, line ends, key ordering and unknown keys stay byte-for-byte (§3.1, §6.3).
 */
export function patchTomlPreservingFormat(rawToml: string, updates: Record<string, unknown>, removals: ReadonlySet<string> = new Set()): string {
  const eol = rawToml.includes("\r\n") ? "\r\n" : "\n";
  // Each line with its own line end.
  const lines = rawToml.split(/(?<=\n)/).filter((line) => line !== "");
  const rendered = (key: string, value: unknown) => formatTomlScalarOrValue(key, value).split(/\r?\n/).map((line) => line + eol);

  const placed = new Set<string>();
  const out: string[] = [];
  let firstTable = -1;
  let index = 0;

  while (index < lines.length) {
    const line = lines[index];
    const trimmed = line.trim();
    if (firstTable < 0 && trimmed.startsWith("[")) firstTable = out.length;
    const match = firstTable < 0 ? TOML_KEY_LINE.exec(trimmed) : null;
    if (!match) {
      out.push(line);
      index += 1;
      continue;
    }
    // `model.name` is a key of the table `model`, not `model`.
    const key = match[2] ? null : tomlKeyName(match[1]);
    let end = index + 1;
    // Advance across multi-line arrays or multi-line basic/literal strings when present.
    const rhs = trimmed.slice(match[0].length).trim();
    if (rhs.startsWith('"""') && !rhs.slice(3).includes('"""')) {
      while (end < lines.length && !lines[end].includes('"""')) end += 1;
      if (end < lines.length) end += 1;
    } else if (rhs.startsWith("'''") && !rhs.slice(3).includes("'''")) {
      while (end < lines.length && !lines[end].includes("'''")) end += 1;
      if (end < lines.length) end += 1;
    } else if (rhs.startsWith("[")) {
      end = arrayEnd(lines, index, trimmed.length - trimmed.slice(match[0].length).trimStart().length);
    }
    if (key !== null && removals.has(key)) {
      placed.add(key);
    } else if (key !== null && Object.prototype.hasOwnProperty.call(updates, key) && updates[key] !== undefined) {
      out.push(...rendered(key, updates[key]));
      placed.add(key);
    } else {
      // A value that spans lines stays as it is: its inner lines are not keys or tables of this file.
      out.push(...lines.slice(index, end));
    }
    index = end;
  }

  const remaining = Object.entries(updates).filter(([key, val]) => !placed.has(key) && !removals.has(key) && val !== undefined);
  const added = remaining.flatMap(([key, val]) => rendered(key, val));
  if (firstTable >= 0) {
    out.splice(firstTable, 0, ...added);
  } else if (added.length > 0) {
    const last = out.length - 1;
    if (last >= 0 && !out[last].endsWith("\n")) out[last] += eol;
    out.push(...added);
  }

  const text = out.join("");
  // A file whose last line has no end keeps it so.
  return !rawToml.endsWith("\n") && text.endsWith("\n") ? text.slice(0, text.endsWith("\r\n") ? -2 : -1) : text;
}

/** The owner of a machine with neither `RAGON_AUTOMATIONS_NODE` nor a node id. */
const UNNAMED_MACHINE = "local";

/** The name given to this machine by the variable or its node id, or null. */
function givenName(homeDir: string): string | null {
  const override = process.env.RAGON_AUTOMATIONS_NODE?.trim();
  if (override) return override;
  try {
    const id = fs.readFileSync(path.join(homeDir, ".config/dreamference/node-id"), "utf8").trim();
    if (id) return id;
  } catch {
    // No node id.
  }
  return null;
}

interface LoadedItem {
  id: string;
  file: JsonObject | null;
  rawToml: string | null;
  sidecar: JsonObject;
  /** Why `ragon.toml` cannot be read: the owner and the settings are then unknown, and nothing is written. */
  sidecarError: string | null;
  /** The file names this machine by its host name; `sidecar` has the name the scheduler knows. */
  renamed: boolean;
  valid: boolean;
  validation_error: string | null;
}

/** The sidecar, or why it cannot be read. A missing file means the defaults. */
function loadSidecar(codexHome: string, id: string): { sidecar: JsonObject; error: string | null } {
  const file = path.join(codexHome, "ragon-automations", id, "ragon.toml");
  let raw: string;
  try {
    raw = fs.readFileSync(file, "utf8");
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code === "ENOENT") return { sidecar: {}, error: null };
    return { sidecar: {}, error: (err as Error).message };
  }
  try {
    const sidecar = parseToml(raw) as JsonObject;
    const error = validateSidecar(sidecar);
    return error ? { sidecar: {}, error } : { sidecar, error: null };
  } catch (err) {
    return { sidecar: {}, error: `TOML parse error: ${(err as Error).message}` };
  }
}

function refuseBrokenSidecar(item: LoadedItem): void {
  if (item.sidecarError) throw new HttpStatusError(409, `ragon.toml is invalid; fix the file first: ${item.sidecarError}`);
}

function sanitizeSidecarInput(raw: JsonObject): { sidecar: JsonObject; error: string | null } {
  const cleaned: JsonObject = {};
  for (const [key, value] of Object.entries(raw)) {
    if (value === undefined) continue;
    if (!ALLOWED_SIDECAR_KEYS.has(key)) {
      return { sidecar: {}, error: `validation error: sidecar key \`${key}\` is not allowed` };
    }
    cleaned[key] = value;
  }
  const err = validateSidecar(cleaned);
  return { sidecar: cleaned, error: err };
}

function validateSidecar(sidecar: JsonObject): string | null {
  if (sidecar.node !== undefined && (typeof sidecar.node !== "string" || !sidecar.node.trim())) {
    return "validation error: sidecar node must be a non-empty string";
  }
  if (sidecar.run_in !== undefined && sidecar.run_in !== "worktree" && sidecar.run_in !== "local") {
    return "validation error: sidecar run_in must be worktree or local";
  }
  if (sidecar.notify !== undefined && (typeof sidecar.notify !== "string" || !["findings", "always", "never"].includes(sidecar.notify))) {
    return "validation error: sidecar notify must be findings, always or never";
  }
  if (sidecar.catch_up !== undefined && sidecar.catch_up !== "once" && sidecar.catch_up !== "skip") {
    return "validation error: sidecar catch_up must be once or skip";
  }
  if (sidecar.catch_up_hours !== undefined) {
    if (typeof sidecar.catch_up_hours !== "number" || !Number.isInteger(sidecar.catch_up_hours) || sidecar.catch_up_hours < 1) {
      return "validation error: sidecar catch_up_hours must be >= 1";
    }
  }
  if (sidecar.max_minutes !== undefined) {
    if (typeof sidecar.max_minutes !== "number" || !Number.isInteger(sidecar.max_minutes) || sidecar.max_minutes < 1 || sidecar.max_minutes > 90) {
      return "validation error: sidecar max_minutes must be 1..90";
    }
  }
  return null;
}

function parseAutomationToml(id: string, raw: string): { file: JsonObject | null; error: string | null } {
  let doc: JsonObject;
  try {
    const parsed = parseToml(raw);
    if (!isObject(parsed)) return { file: null, error: "TOML root must be a table" };
    doc = parsed as JsonObject;
  } catch (err) {
    return { file: null, error: `TOML parse error: ${(err as Error).message}` };
  }
  if (doc.version !== undefined && (!Number.isInteger(doc.version) || doc.version !== 1)) {
    return { file: null, error: `validation error: unsupported automation version ${String(doc.version)}` };
  }
  const kind = doc.kind;
  const status = doc.status;
  const name = doc.name;
  const prompt = doc.prompt;
  const rrule = doc.rrule;
  if (kind !== "cron" && kind !== "heartbeat") return { file: null, error: "validation error: kind must be cron or heartbeat" };
  if (status !== "ACTIVE" && status !== "PAUSED") return { file: null, error: "validation error: status must be ACTIVE or PAUSED" };
  if (typeof name !== "string" || !name.trim()) return { file: null, error: "validation error: name must be non-empty" };
  if (typeof prompt !== "string") return { file: null, error: "validation error: prompt must be a string" };
  if (typeof rrule !== "string") return { file: null, error: "validation error: rrule must be a string" };
  const rruleErr = validateRrule(rrule);
  if (rruleErr) return { file: null, error: rruleErr };
  const cwds = doc.cwds === undefined ? [] : Array.isArray(doc.cwds) && doc.cwds.every((c) => typeof c === "string") ? (doc.cwds as string[]) : null;
  if (cwds === null) return { file: null, error: "validation error: cwds must be an array of strings" };
  if (cwds.length > MAX_PROJECTS) return { file: null, error: `validation error: at most ${MAX_PROJECTS} projects per automation` };
  if (cwds.some((c) => !c.trim())) return { file: null, error: "validation error: cwds must not contain empty paths" };
  if (kind === "cron" && Array.from(prompt).length > MAX_STANDALONE_PROMPT_CHARS) {
    return { file: null, error: `validation error: standalone prompt exceeds ${MAX_STANDALONE_PROMPT_CHARS} characters` };
  }
  // The scheduler reads these as strings or not at all.
  for (const key of ["model", "reasoning_effort", "target_thread_id", "destination"]) {
    if (doc[key] !== undefined && typeof doc[key] !== "string") {
      return { file: null, error: `validation error: key '${key}' must be a string` };
    }
  }
  if (kind === "heartbeat") {
    if (typeof doc.target_thread_id !== "string" || !doc.target_thread_id.trim()) {
      return { file: null, error: "validation error: heartbeat requires target_thread_id" };
    }
    // As `file_validate` of `ragon-rs/automations/src/engine.rs` has it: 128 bytes, Unicode white space.
    const tid = doc.target_thread_id;
    if (Buffer.byteLength(tid) > 128 || /[/\\\p{Cc}\p{White_Space}]|:\/\//u.test(tid) || tid === "." || tid === "..") {
      return { file: null, error: `validation error: invalid heartbeat target_thread_id '${tid}'` };
    }
    if (doc.destination !== undefined && doc.destination !== "thread") {
      return { file: null, error: `validation error: heartbeat destination must be 'thread', got '${String(doc.destination)}'` };
    }
    const hbErr = validateHeartbeatPrompt(typeof doc.id === "string" ? doc.id : id, prompt);
    if (hbErr) return { file: null, error: hbErr };
  }
  const extra: JsonObject = {};
  for (const [k, v] of Object.entries(doc)) {
    if (!KNOWN_FILE_KEYS.has(k)) extra[k] = v;
  }
  const file: JsonObject = {
    version: typeof doc.version === "number" ? doc.version : 1,
    id: typeof doc.id === "string" ? doc.id : id,
    kind,
    name,
    prompt,
    status,
    rrule,
    cwds,
    ...(typeof doc.model === "string" ? { model: doc.model } : {}),
    ...(typeof doc.reasoning_effort === "string" ? { reasoning_effort: doc.reasoning_effort } : {}),
    ...(typeof doc.target_thread_id === "string" ? { target_thread_id: doc.target_thread_id } : {}),
    ...(typeof doc.destination === "string" ? { destination: doc.destination } : {}),
    created_at: typeof doc.created_at === "number" ? doc.created_at : 0,
    updated_at: typeof doc.updated_at === "number" ? doc.updated_at : 0,
    extra,
  };
  return { file, error: null };
}

function loadOne(codexHome: string, id: string, formerName: string | null = null): LoadedItem | null {
  const tomlPath = path.join(codexHome, "automations", id, "automation.toml");
  if (!fs.existsSync(tomlPath)) return null;
  const raw = fs.readFileSync(tomlPath, "utf8");
  const { sidecar, error: sidecarError } = loadSidecar(codexHome, id);
  const renamed = formerName !== null && sidecar.node === formerName;
  if (renamed) sidecar.node = UNNAMED_MACHINE;
  const { file, error } = parseAutomationToml(id, raw);
  return {
    id,
    file,
    rawToml: raw,
    sidecar,
    sidecarError,
    renamed,
    valid: file !== null && error === null && sidecarError === null,
    validation_error: error ?? (sidecarError && `ragon.toml: ${sidecarError}`),
  };
}

function listAll(codexHome: string, formerName: string | null): LoadedItem[] {
  const root = path.join(codexHome, "automations");
  let entries: fs.Dirent[];
  try {
    entries = fs.readdirSync(root, { withFileTypes: true });
  } catch {
    return [];
  }
  return entries
    .filter((entry) => entry.isDirectory() && validateId(entry.name) === null)
    .map((entry) => entry.name)
    .sort()
    .map((id) => loadOne(codexHome, id, formerName))
    .filter((item): item is LoadedItem => item !== null);
}

function loadNextDue(codexHome: string): Record<string, number | null> {
  try {
    const raw = JSON.parse(fs.readFileSync(path.join(codexHome, "ragon-automations", "scheduler.json"), "utf8")) as JsonObject;
    return isObject(raw.next_due_ms) ? (raw.next_due_ms as Record<string, number | null>) : {};
  } catch {
    return {};
  }
}

function viewItem(item: LoadedItem, machine: string, nextDue: Record<string, number | null>): JsonObject {
  const owner = typeof item.sidecar.node === "string" && item.sidecar.node ? item.sidecar.node : machine;
  const view: JsonObject = {
    id: item.id,
    file: item.file,
    sidecar: item.sidecar,
    owner,
    foreign: owner !== machine,
    valid: item.valid,
    validation_error: item.validation_error,
    next_due_ms: nextDue[item.id] ?? null,
  };
  // As `ragon web` does (api.rs): only the machine that runs a schedule knows the zone of its local times.
  if (owner === machine) view.timezone = localTimezone();
  return view;
}

const localTimezone = (): string => Intl.DateTimeFormat().resolvedOptions().timeZone;

/** A local write never names another machine as the owner (mirrors `validate_local_sidecar_owner`). */
function refuseForeignSidecarNode(sidecar: JsonObject, machine: string): void {
  const node = sidecar.node;
  if (node === undefined) return;
  if (typeof node !== "string" || !node) throw new HttpStatusError(400, "sidecar: node must name this machine");
  if (node !== machine) throw new HttpStatusError(409, `owned by ${node}`);
}

class HttpStatusError extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/** Executes `/api/automations[/:id]` directly against `$CODEX_HOME` when `ragon web` is not serving it. */
export function localAutomationsRequest(
  codexHome: string,
  homeDir: string,
  method: AutomationHttpMethod,
  routePath: string,
  body?: unknown,
  nowMs = Date.now(),
  alreadyLocked = false,
): unknown {
  const given = givenName(homeDir);
  // The CLI and the scheduler use the same name.
  const machine = given ?? UNNAMED_MACHINE;
  // Earlier apps saved the host name of a machine without a name of its own (#6261).
  const formerName = given === null ? os.hostname() || null : null;
  if (method === "GET" && routePath === "/api/automations") {
    const nextDue = loadNextDue(codexHome);
    return {
      machine,
      timezone: localTimezone(),
      automations: listAll(codexHome, formerName).map((item) => viewItem(item, machine, nextDue)),
    };
  }
  if (method === "POST" && routePath === "/api/automations") {
    if (!isObject(body)) throw new HttpStatusError(400, "send an automation as JSON");
    for (const key of Object.keys(body)) {
      if (FORBIDDEN_PERMISSION_KEYS.has(key)) {
        throw new HttpStatusError(400, `cannot change sandbox or approval permissions (\`${key}\`)`);
      }
    }
    const kind = body.kind === "heartbeat" ? "heartbeat" : body.kind === "cron" ? "cron" : null;
    if (!kind) throw new HttpStatusError(400, "kind must be cron or heartbeat");
    const name = typeof body.name === "string" ? body.name.trim() : "";
    if (!name) throw new HttpStatusError(400, "name must be non-empty");
    if (typeof body.prompt !== "string") throw new HttpStatusError(400, "prompt is required");
    const prompt = body.prompt;
    const status = body.status === "PAUSED" ? "PAUSED" : body.status === "ACTIVE" ? "ACTIVE" : null;
    if (!status) throw new HttpStatusError(400, "status must be ACTIVE or PAUSED");
    if (typeof body.rrule !== "string") throw new HttpStatusError(400, "rrule is required");
    const rrule = body.rrule.trim();
    const rruleErr = validateRrule(rrule);
    if (rruleErr) throw new HttpStatusError(400, rruleErr);
    const cwds = Array.isArray(body.cwds) && body.cwds.every((c) => typeof c === "string") ? (body.cwds as string[]) : null;
    if (!cwds) throw new HttpStatusError(400, "cwds must be an array of strings");
    if (cwds.some((c) => !c.trim())) throw new HttpStatusError(400, "cwds must not contain empty paths");
    if (kind === "cron" && Array.from(prompt).length > MAX_STANDALONE_PROMPT_CHARS) {
      throw new HttpStatusError(400, `the prompt is longer than ${MAX_STANDALONE_PROMPT_CHARS} characters`);
    }
    if (cwds.length > MAX_PROJECTS) throw new HttpStatusError(400, `at most ${MAX_PROJECTS} projects per automation`);
    if (body.destination !== undefined && body.destination !== null && body.destination !== "thread" && body.destination !== "local") {
      throw new HttpStatusError(400, "destination must be thread or local");
    }

    const requestedId = typeof body.id === "string" && body.id.trim() ? body.id.trim() : null;
    if (requestedId) {
      const idErr = validateId(requestedId);
      if (idErr) throw new HttpStatusError(400, idErr);
    }
    const id = requestedId ?? makeAutomationId(name);
    const idErr = validateId(id);
    if (idErr) throw new HttpStatusError(400, idErr);

    if (kind === "heartbeat") {
      if (typeof body.target_thread_id !== "string" || !body.target_thread_id.trim()) {
        throw new HttpStatusError(400, "validation error: heartbeat requires target_thread_id");
      }
      if (body.destination !== undefined && body.destination !== null && body.destination !== "thread") {
        throw new HttpStatusError(400, `validation error: heartbeat destination must be 'thread', got '${String(body.destination)}'`);
      }
      const hbErr = validateHeartbeatPrompt(id, prompt);
      if (hbErr) throw new HttpStatusError(400, hbErr);
    }

    let sidecar: JsonObject = {};
    if (body.sidecar !== undefined && body.sidecar !== null) {
      if (!isObject(body.sidecar)) throw new HttpStatusError(400, "sidecar must be an object");
      const sanitized = sanitizeSidecarInput(body.sidecar);
      if (sanitized.error) throw new HttpStatusError(400, sanitized.error);
      sidecar = sanitized.sidecar;
      refuseForeignSidecarNode(sidecar, machine);
    }
    if (typeof sidecar.node !== "string" || !sidecar.node.trim()) sidecar.node = machine;
    const sidecarErr = validateSidecar(sidecar);
    if (sidecarErr) throw new HttpStatusError(400, sidecarErr);

    const sanitizedExtra = filterExtraTable(body.extra);

    return withStoreLock(codexHome, alreadyLocked, () => {
      const existing = listAll(codexHome, formerName);
      if (existing.some((item) => item.id === id)) {
        throw new HttpStatusError(400, `validation error: automation \`${id}\` already exists`);
      }
      if (status === "ACTIVE" && sidecar.node === machine) {
        const activeCount = existing.filter(
          (item) =>
            item.valid &&
            (item.sidecar.node === undefined || item.sidecar.node === machine) &&
            item.file?.status === "ACTIVE" &&
            item.file?.kind === kind,
        ).length;
        const limit = kind === "heartbeat" ? MAX_ACTIVE_HEARTBEATS : MAX_ACTIVE_STANDALONE;
        if (activeCount >= limit) {
          throw new HttpStatusError(409, `${limit} active ${kind} automations on this machine is the limit`);
        }
      }

      const tomlDoc: JsonObject = {
        ...sanitizedExtra,
        version: 1,
        id,
        kind,
        name,
        prompt,
        status,
        rrule: normalizeNewRrule(rrule),
        cwds,
        ...(typeof body.model === "string" && body.model ? { model: body.model } : {}),
        ...(typeof body.reasoning_effort === "string" && body.reasoning_effort ? { reasoning_effort: body.reasoning_effort } : {}),
        ...(typeof body.target_thread_id === "string" && body.target_thread_id ? { target_thread_id: body.target_thread_id } : {}),
        ...(typeof body.destination === "string" && body.destination ? { destination: body.destination } : {}),
        created_at: nowMs,
        updated_at: nowMs,
      };
      const renderedToml = `${stringifyToml(tomlDoc).trimEnd()}\n`;
      const checked = parseAutomationToml(id, renderedToml);
      if (checked.error) throw new HttpStatusError(400, checked.error);
      atomicWrite(path.join(codexHome, "ragon-automations", id, "ragon.toml"), `${stringifyToml(sidecar).trimEnd()}\n`);
      atomicWrite(path.join(codexHome, "automations", id, "automation.toml"), renderedToml);
      const created = loadOne(codexHome, id);
      if (!created) throw new HttpStatusError(500, "could not load created automation");
      return { automation: viewItem(created, machine, loadNextDue(codexHome)) };
    });
  }

  const itemMatch = /^\/api\/automations\/([^/]+)$/.exec(routePath);
  if (itemMatch) {
    const id = decodeURIComponent(itemMatch[1]);
    const idErr = validateId(id);
    if (idErr) throw new HttpStatusError(400, idErr);

    if (method === "PATCH") {
      if (!isObject(body)) throw new HttpStatusError(400, "send a patch as JSON");
      for (const key of Object.keys(body)) {
        if (FORBIDDEN_PERMISSION_KEYS.has(key)) {
          throw new HttpStatusError(400, `cannot change sandbox or approval permissions (\`${key}\`)`);
        }
      }
      return withStoreLock(codexHome, alreadyLocked, () => {
        const current = loadOne(codexHome, id, formerName);
        if (!current) throw new HttpStatusError(404, `not found: ${id}`);
        refuseBrokenSidecar(current);
        const owner = typeof current.sidecar.node === "string" && current.sidecar.node ? current.sidecar.node : machine;
        if (owner !== machine) throw new HttpStatusError(409, `owned by ${owner}`);
        if (!current.file || current.rawToml === null) {
          throw new HttpStatusError(409, "the automation file is invalid; fix the file first");
        }

        const nextKind = typeof body.kind === "string" ? body.kind : String(current.file.kind);
        if (nextKind !== "cron" && nextKind !== "heartbeat") throw new HttpStatusError(400, "kind must be cron or heartbeat");
        const nextPrompt = typeof body.prompt === "string" ? body.prompt : String(current.file.prompt);
        const nextCwds = Array.isArray(body.cwds) ? (body.cwds as string[]) : (current.file.cwds as string[]);
        if (nextKind === "cron" && Array.from(nextPrompt).length > MAX_STANDALONE_PROMPT_CHARS) {
          throw new HttpStatusError(400, `the prompt is longer than ${MAX_STANDALONE_PROMPT_CHARS} characters`);
        }
        if (nextCwds.length > MAX_PROJECTS) throw new HttpStatusError(400, `at most ${MAX_PROJECTS} projects per automation`);
        if (typeof body.rrule === "string") {
          const rruleErr = validateRrule(body.rrule);
          if (rruleErr) throw new HttpStatusError(400, rruleErr);
        }
        if (body.destination !== undefined && body.destination !== null && body.destination !== "thread" && body.destination !== "local") {
          throw new HttpStatusError(400, "destination must be thread or local");
        }
        if (nextKind === "heartbeat" && (body.prompt !== undefined || body.kind !== undefined)) {
          const hbErr = validateHeartbeatPrompt(id, nextPrompt);
          if (hbErr) throw new HttpStatusError(400, hbErr);
        }

        let mergedSidecar: JsonObject | null = null;
        if (body.sidecar !== undefined) {
          if (!isObject(body.sidecar)) throw new HttpStatusError(400, "sidecar must be an object");
          const sanitized = sanitizeSidecarInput(body.sidecar);
          if (sanitized.error) throw new HttpStatusError(400, sanitized.error);
          refuseForeignSidecarNode(sanitized.sidecar, machine);
          mergedSidecar = { ...current.sidecar, ...sanitized.sidecar };
        }

        const nextStatus = typeof body.status === "string" ? body.status : String(current.file.status);
        if (nextStatus !== "ACTIVE" && nextStatus !== "PAUSED") throw new HttpStatusError(400, "status must be ACTIVE or PAUSED");
        const activating = nextStatus === "ACTIVE" && current.file.status !== "ACTIVE";
        if (activating || (nextKind !== current.file.kind && current.file.status === "ACTIVE")) {
          const activeCount = listAll(codexHome, formerName).filter(
            (item) =>
              item.id !== id &&
              item.valid &&
              (item.sidecar.node === undefined || item.sidecar.node === machine) &&
              item.file?.status === "ACTIVE" &&
              item.file?.kind === nextKind,
          ).length;
          const limit = nextKind === "heartbeat" ? MAX_ACTIVE_HEARTBEATS : MAX_ACTIVE_STANDALONE;
          if (activeCount >= limit) {
            throw new HttpStatusError(409, `${limit} active ${nextKind} automations on this machine is the limit`);
          }
        }

        const updates: Record<string, unknown> = {};
        for (const key of ["kind", "name", "prompt", "status", "cwds", "model", "reasoning_effort", "target_thread_id", "destination"]) {
          if (body[key] !== undefined && body[key] !== null) updates[key] = body[key];
        }
        // null clears these two; what is not sent stays as it was.
        const removals = new Set(["model", "reasoning_effort"].filter((key) => body[key] === null));
        if (typeof body.rrule === "string") {
          updates.rrule = preserveRrulePrefix(String(current.file.rrule), body.rrule);
        }
        for (const [k, v] of Object.entries(filterExtraTable(body.extra))) {
          updates[k] = v;
        }
        updates.updated_at = nowMs;

        const nextToml = patchTomlPreservingFormat(current.rawToml, updates, removals);
        const checked = parseAutomationToml(id, nextToml);
        if (checked.error) throw new HttpStatusError(400, checked.error);
        atomicWrite(path.join(codexHome, "automations", id, "automation.toml"), nextToml);
        if (mergedSidecar || current.renamed) {
          atomicWrite(path.join(codexHome, "ragon-automations", id, "ragon.toml"), `${stringifyToml(mergedSidecar ?? current.sidecar).trimEnd()}\n`);
        }
        const updated = loadOne(codexHome, id);
        if (!updated) throw new HttpStatusError(500, "could not load updated automation");
        return { automation: viewItem(updated, machine, loadNextDue(codexHome)) };
      });
    }

    if (method === "DELETE") {
      return withStoreLock(codexHome, alreadyLocked, () => {
        const current = loadOne(codexHome, id, formerName);
        if (!current) throw new HttpStatusError(404, `not found: ${id}`);
        refuseBrokenSidecar(current);
        const owner = typeof current.sidecar.node === "string" && current.sidecar.node ? current.sidecar.node : machine;
        if (owner !== machine) throw new HttpStatusError(409, `owned by ${owner}`);

        const stamp = `${nowMs}-${crypto.randomBytes(3).toString("hex")}`;
        const trashSlot = path.join(codexHome, "automations-trash", `${id}-${stamp}`);
        privateDir(trashSlot);
        const upstreamDir = path.join(codexHome, "automations", id);
        const sidecarDir = path.join(codexHome, "ragon-automations", id);
        if (fs.existsSync(upstreamDir)) fs.renameSync(upstreamDir, path.join(trashSlot, "automation"));
        try {
          if (fs.existsSync(sidecarDir)) fs.renameSync(sidecarDir, path.join(trashSlot, "sidecar"));
        } catch (err) {
          // Put the first folder back so a retry finds the automation where it was. Where that fails
          // too, this throws and the trash slot, which then holds the only copy, stays.
          const trashed = path.join(trashSlot, "automation");
          if (fs.existsSync(trashed)) fs.renameSync(trashed, upstreamDir);
          fs.rmSync(trashSlot, { recursive: true, force: true });
          throw err;
        }
        return { deleted: id };
      });
    }
  }

  throw new HttpStatusError(404, "no such automations route");
}

interface WebEndpoint {
  port: number;
  certificate: string | null;
}

const DESKTOP_TLS_NAME = "ragon-desktop.localhost";
const WEB_IDENTITY_ERROR = "The app could not verify ragon web. Update or restart ragon web and try again.";

function runningWebEndpoint(codexHome: string): WebEndpoint | null {
  const state = path.join(codexHome, "web");
  const uid = process.getuid?.();
  let fd: number | undefined;
  try {
    if (uid !== undefined) {
      const dir = fs.lstatSync(state);
      if (!dir.isDirectory() || dir.uid !== uid || (dir.mode & 0o022) !== 0) throw new LocalWebRefused(WEB_IDENTITY_ERROR);
    }
    fd = fs.openSync(path.join(state, "server.json"), fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0) | (fs.constants.O_NONBLOCK ?? 0));
    const marker = fs.fstatSync(fd);
    if (!marker.isFile() || (uid !== undefined && (marker.uid !== uid || (marker.mode & 0o022) !== 0))) {
      throw new LocalWebRefused(WEB_IDENTITY_ERROR);
    }
    const raw = JSON.parse(fs.readFileSync(fd, "utf8")) as JsonObject;
    if (typeof raw.port !== "number" || !Number.isInteger(raw.port) || raw.port < 1 || raw.port > 65535) {
      throw new LocalWebRefused(WEB_IDENTITY_ERROR);
    }
    return {
      port: raw.port,
      certificate: typeof raw.desktop_certificate === "string" && raw.desktop_certificate ? raw.desktop_certificate : null,
    };
  } catch (err) {
    if ((err as NodeJS.ErrnoException).code === "ENOENT") return null;
    throw new LocalWebRefused(WEB_IDENTITY_ERROR);
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
}

/** Preserves the local-store fallback when web is stopped. This probe sends no application data. */
function listenerAbsent(port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const socket = net.createConnection({ host: "127.0.0.1", port, timeout: 5_000 });
    const finish = (absent: boolean) => {
      socket.destroy();
      resolve(absent);
    };
    socket.on("connect", () => finish(false));
    socket.on("timeout", () => finish(false));
    socket.on("error", (err: NodeJS.ErrnoException) => finish(err.code === "ECONNREFUSED"));
  });
}

function webRequestOptions(port: number, certificate: string): https.RequestOptions {
  return {
    hostname: "127.0.0.1",
    port,
    servername: DESKTOP_TLS_NAME,
    ca: certificate,
    rejectUnauthorized: true,
    agent: false,
  };
}

/** Writes HTTP bytes only after this request's own TLS connection has authenticated the server. */
function sendVerified(request: http.ClientRequest, body?: string): void {
  request.once("socket", (socket: TLSSocket) => {
    socket.once("secureConnect", () => {
      if (!socket.authorized) {
        request.destroy(new LocalWebRefused(WEB_IDENTITY_ERROR));
        return;
      }
      request.end(body, "utf8");
    });
  });
}

function issueWebLoginCode(codexHome: string): { code: string; target: string } {
  const code = crypto.randomBytes(16).toString("hex");
  const hash = crypto.createHash("sha256").update(code, "utf8").digest("hex");
  const expires = Math.floor(Date.now() / 1000) + LOGIN_CODE_LIFETIME_SECS;
  // A folder of the app's own (ragon-rs/web/src/auth.rs `take_app_code`): a ragon web older than the
  // app's session trades any code in `web/logins` for a session of its whole UI, and never sees this one.
  const target = path.join(codexHome, "web", "app-logins", hash);
  atomicWrite(target, JSON.stringify({ expires, purpose: "app" }));
  return { code, target };
}

function loopbackRequest(
  port: number,
  certificate: string,
  method: string,
  routePath: string,
  headers: Record<string, string>,
  body?: string,
  timeout = 5_000,
  maxBytes = Infinity,
): Promise<{ status: number; body: string }> {
  return new Promise((resolve, reject) => {
    const req = https.request(
      {
        ...webRequestOptions(port, certificate),
        path: routePath,
        method,
        headers: {
          Host: `127.0.0.1:${port}`,
          Connection: "close",
          ...headers,
          ...(body !== undefined ? { "Content-Length": String(Buffer.byteLength(body, "utf8")) } : {}),
        },
        timeout,
      },
      (res) => {
        const chunks: Buffer[] = [];
        let bytes = 0;
        const tooLarge = () => req.destroy(new Error("the answer is too large"));
        res.on("error", reject);
        if (Number(res.headers["content-length"]) > maxBytes) return void tooLarge();
        res.on("data", (chunk: Buffer) => {
          bytes += chunk.length;
          if (bytes > maxBytes) tooLarge();
          else chunks.push(chunk);
        });
        res.on("end", () => {
          resolve({
            status: res.statusCode ?? 0,
            body: Buffer.concat(chunks).toString("utf8"),
          });
        });
      },
    );
    req.on("timeout", () => req.destroy(new Error("timeout")));
    req.on("error", reject);
    sendVerified(req, body);
  });
}

const APP_HEADER = "X-Ragon-App";
const APP_COOKIE = "ragon_app_session";

interface AppSession {
  codexHome: string;
  port: number;
  certificate: string;
  cookie: string;
  /** The sign-in's request, left open: `ragon web` ends the session when it closes. */
  request: http.ClientRequest;
}

let cachedSession: AppSession | null = null;
let signingIn: (WebEndpoint & { codexHome: string; result: Promise<AppSession | null> }) | null = null;

/** Ends the app's session with `ragon web`: on quitting, and before another one is asked for. */
export function closeLocalWebSession(): void {
  const held = cachedSession;
  cachedSession = null;
  held?.request.destroy();
}

/** `ragon web` runs here and gave the app no session: said to the user, never papered over with the local store. */
export class LocalWebRefused extends Error {}

/** It refused the app's account: signed out, another account, or a sign-in that ran out while the app was idle. */
class LocalWebNeedsSignIn extends LocalWebRefused {}

/** Renews the app's own sign-in where it only ran out (`ragon login status` does); main.ts gives it. */
export type RenewSignIn = () => Promise<unknown>;
const RENEW_AT_MOST_EVERY_MS = 60_000;
let renewedAt = -Infinity;

/** What the refusal's body says for a person, else the status. */
function refusalReason(status: number, body: string): string {
  try {
    const said = (JSON.parse(body) as JsonObject).error_description;
    if (typeof said === "string" && said) return said;
  } catch {
    // Not JSON: the status says it.
  }
  return `ragon web did not sign the app in (${status}). Restart ragon web, or update it.`;
}

/** The app's cookie, only when the answer sets that one cookie and no other. */
function appCookie(headers: http.IncomingHttpHeaders): string | null {
  const set = headers["set-cookie"] ?? [];
  const pair = set.length === 1 ? (set[0]?.split(";")[0]?.trim() ?? "") : "";
  return pair.startsWith(`${APP_COOKIE}=`) && pair.length > APP_COOKIE.length + 1 ? pair : null;
}

/** Redeems `code`. A session is answered at once, with its connection left open; anything else is read to its end. */
function redeemCode(port: number, certificate: string, code: string): Promise<{ request: http.ClientRequest; cookie: string } | { status: number; body: string }> {
  return new Promise((resolve, reject) => {
    const request = https.request(
      {
        ...webRequestOptions(port, certificate),
        path: `/login?code=${code}`,
        headers: { Host: `127.0.0.1:${port}`, Connection: "close", [APP_HEADER]: "1" },
        timeout: 5_000,
      },
      (res) => {
        const status = res.statusCode ?? 0;
        res.on("error", reject);
        if (status === 200) {
          const cookie = appCookie(res.headers);
          if (!cookie) {
            request.destroy();
            resolve({ status, body: "" });
            return;
          }
          // From here on the connection is only held, not waited for, and keeps no process alive.
          request.setTimeout(0);
          res.socket.unref();
          res.on("close", () => {
            if (cachedSession?.request === request) cachedSession = null;
          });
          res.resume();
          resolve({ request, cookie });
          return;
        }
        const chunks: Buffer[] = [];
        res.on("data", (chunk: Buffer) => chunks.push(chunk));
        res.on("end", () => resolve({ status, body: Buffer.concat(chunks).toString("utf8") }));
      },
    );
    request.on("timeout", () => request.destroy(new Error("timeout")));
    request.on("error", reject);
    sendVerified(request);
  });
}

/**
 * The app's session from `ragon web` on this machine. Null when there is no `ragon web` to ask: it
 * never ran, nothing listens on its port, this node is a secondary, whose `ragon web` only
 * redirects (307) to the primary, or it runs no scheduler (503). Throws `LocalWebRefused` when it
 * is there and gives none.
 */
async function signInLocalWeb(codexHome: string, { port, certificate }: WebEndpoint): Promise<AppSession | null> {
  if (!fs.existsSync(path.join(codexHome, "web", "token"))) return null;
  if (!certificate) {
    if (await listenerAbsent(port)) return null;
    throw new LocalWebRefused(WEB_IDENTITY_ERROR);
  }
  let issued: { code: string; target: string };
  try {
    issued = issueWebLoginCode(codexHome);
  } catch (err) {
    throw new LocalWebRefused(`the app could not write its sign-in code for ragon web: ${err instanceof Error ? err.message : String(err)}`);
  }
  try {
    const answer = await redeemCode(port, certificate, issued.code);
    if ("cookie" in answer) return { codexHome, port, certificate, ...answer };
    if (answer.status === 307 || answer.status === 503) return null;
    const reason = refusalReason(answer.status, answer.body);
    throw answer.status === 403 ? new LocalWebNeedsSignIn(reason) : new LocalWebRefused(reason);
  } catch (err) {
    if (err instanceof LocalWebRefused) throw err;
    if ((err as NodeJS.ErrnoException).code === "ECONNREFUSED") return null;
    throw new LocalWebRefused(WEB_IDENTITY_ERROR);
  } finally {
    // Spent by a `ragon web` that knows it; never left behind by one that does not.
    fs.rmSync(issued.target, { force: true });
  }
}

/** [`signInLocalWeb`], once more after `renew` when the app's own sign-in may only have run out. */
async function signInRenewed(codexHome: string, endpoint: WebEndpoint, renew?: RenewSignIn): Promise<AppSession | null> {
  try {
    return await signInLocalWeb(codexHome, endpoint);
  } catch (err) {
    if (!(err instanceof LocalWebNeedsSignIn) || !renew || performance.now() - renewedAt < RENEW_AT_MOST_EVERY_MS) throw err;
    renewedAt = performance.now();
    // Whether it renewed anything, the second answer says.
    await renew().catch(() => {});
    return signInLocalWeb(codexHome, endpoint);
  }
}

export interface WebSession {
  request(method: string, routePath: string, body?: string, timeout?: number, maxBytes?: number): Promise<{ status: number; body: string }>;
}

function authenticatedSession({ port, certificate, cookie }: AppSession): WebSession {
  return {
    request: (method, routePath, body, timeout, maxBytes) => loopbackRequest(port, certificate, method, routePath, {
      Cookie: cookie,
      Origin: `https://127.0.0.1:${port}`,
      ...(body !== undefined ? { "Content-Type": "application/json" } : {}),
    }, body, timeout, maxBytes),
  };
}

/**
 * A signed-in session with this machine's ragon web, whose requests use the same local identity.
 * Null without a server, LocalWebRefused when it refuses a session or cannot be verified.
 * `fresh` drops the session at hand first (after a 401).
 */
export async function localWebSession(codexHome: string, fresh = false, renew?: RenewSignIn): Promise<WebSession | null> {
  const endpoint = runningWebEndpoint(codexHome);
  if (!endpoint) {
    signingIn = null;
    closeLocalWebSession();
    return null;
  }
  const { port, certificate } = endpoint;
  if (cachedSession && !fresh && cachedSession.codexHome === codexHome && cachedSession.port === port && cachedSession.certificate === certificate) {
    return authenticatedSession(cachedSession);
  }
  // One sign-in for callers that ask together: a second one's connection would be held by nobody.
  if (!signingIn || signingIn.codexHome !== codexHome || signingIn.port !== port || signingIn.certificate !== certificate) {
    closeLocalWebSession();
    const asked = { codexHome, ...endpoint, result: signInRenewed(codexHome, endpoint, renew) };
    signingIn = asked;
    const done = () => {
      if (signingIn === asked) signingIn = null;
    };
    asked.result = asked.result.then(
      (session) => {
        if (signingIn !== asked) {
          session?.request.destroy();
          return null;
        }
        done();
        closeLocalWebSession();
        // Closed while it was being handed over: the next call signs in again.
        if (session && !session.request.destroyed) cachedSession = session;
        return session;
      },
      (err: unknown) => {
        done();
        throw err;
      },
    );
  }
  const session = await signingIn.result;
  return session && authenticatedSession(session);
}

/** `[features] scheduled_view`: the runs, their actions and other machines' automations in Scheduled. Off by default. */
export function scheduledViewEnabled(codexHome: string | null): boolean {
  if (codexHome === null) return false;
  try {
    const { features } = parseToml(fs.readFileSync(path.join(codexHome, "config.toml"), "utf8"));
    return isObject(features) && features.scheduled_view === true;
  } catch {
    return false;
  }
}

/** Routes only `ragon web`'s scheduler answers: the local store keeps automations, not their runs. */
const WEB_ROUTES: Array<[AutomationHttpMethod, RegExp]> = [
  ["GET", /^\/api\/automations\/runs(\?archived=false)?$/],
  ["GET", /^\/api\/automations\/reports\?after=\d{1,16}&desktop=1$/],
  ["GET", /^\/api\/automations\/runs\/[A-Za-z0-9_-]{1,128}\/diff$/],
  ["POST", /^\/api\/automations\/runs\/[A-Za-z0-9_-]{1,128}\/(read|archive|pin|apply|discard)$/],
  ["POST", /^\/api\/automations\/(?!(?:runs|reports|owners)\/)[A-Za-z0-9_-]{1,128}\/run$/],
  ["POST", /^\/api\/automations\/owners\/(?:[A-Za-z0-9._~-]|%(?!2E|2F|5C)[0-9A-F]{2}){1,384}\/entries(?:\/[A-Za-z0-9_-]{1,128}\/run)?$/],
  ["PATCH", /^\/api\/automations\/owners\/(?:[A-Za-z0-9._~-]|%(?!2E|2F|5C)[0-9A-F]{2}){1,384}\/entries\/[A-Za-z0-9_-]{1,128}$/],
  ["DELETE", /^\/api\/automations\/owners\/(?:[A-Za-z0-9._~-]|%(?!2E|2F|5C)[0-9A-F]{2}){1,384}\/entries\/[A-Za-z0-9_-]{1,128}$/],
];

/** Apply, Discard and the diff run Git over a whole checkout. */
const GIT_TIMEOUT_MS = 120_000;

export const WEB_NEEDED = "Automation runs need ragon web on this machine: start it with `ragon web start`.";

/** The scheduler ticks at least once a minute (`MAX_SLEEP_MS` in ragon-rs/automations-sched/src/engine.rs). */
const TICK_IS_FRESH_MS = 120_000;
// Allow a recent tick from before a small backward clock step until the scheduler writes again.
const FUTURE_TICK_GRACE_MS = 5 * 60_000;

/** Whether a scheduler of this user ticks over this store now: a tick waits for its runner to be there. */
function schedulerTicks(codexHome: string, nowMs: number): boolean {
  try {
    const state: unknown = JSON.parse(fs.readFileSync(path.join(codexHome, "ragon-automations", "scheduler.json"), "utf8"));
    if (!isObject(state) || typeof state.last_tick_ms !== "number") return false;
    const age = nowMs - state.last_tick_ms;
    return age >= -FUTURE_TICK_GRACE_MS && age <= TICK_IS_FRESH_MS;
  } catch {
    return false;
  }
}

/** What to say on a platform where nothing runs a schedule now. Every test that expects these words takes them from here. */
export function nothingRunsHere(platform: NodeJS.Platform): string {
  if (platform === "darwin") return "Nothing on this Mac runs scheduled automations now. Start `ragon web` with `ragon web start`.";
  if (platform === "win32") {
    return "Nothing on this PC runs scheduled automations now. Start `ragon web` with `ragon web start`; it runs them only in the elevated Windows sandbox, which install.ps1 sets up.";
  }
  return "Scheduled automations run on Linux, macOS and Windows only. Nothing on this computer runs them.";
}

/**
 * What this computer's own store says where nothing runs a schedule (`not_run_here`), or null. On Linux
 * `ragon web` is there from the installation; on a Mac and on Windows it runs once its user started it,
 * and on Windows its scheduler waits for the sandbox.
 */
function notRunHere(platform: NodeJS.Platform, codexHome: string): string | null {
  if (platform === "linux") return null;
  const startable = platform === "darwin" || platform === "win32";
  return startable && schedulerTicks(codexHome, Date.now()) ? null : nothingRunsHere(platform);
}

/**
 * What the scheduler's own code says of the machine's requirements file: why it cannot be read, null
 * when nothing is wrong with it, undefined when it could not be asked.
 */
export type MachineRequirements = (codexHome: string) => Promise<string | null | undefined>;

const NOT_ASKED = "Ragon could not ask the scheduler for this machine's requirements file, so it is not known whether that file can be read. `ragon automations doctor` says more.";

/**
 * Asks `ragon automations doctor`, which finds and reads the file with the scheduler's code
 * (`system_requirements_path` in automations-sched/src/host.rs): the app has no rule of its own for its place.
 */
export function machineRequirements(ragon: () => string | null, env: NodeJS.ProcessEnv = process.env): MachineRequirements {
  return (codexHome) =>
    new Promise((resolve) => {
      const program = ragon();
      if (!program) return resolve(undefined);
      const run = command(program, ["automations", "doctor", "--json"]);
      // It exits with 1 when it reports an issue: only what it printed tells an answer from none.
      execTimed(run.file, run.args, { env: { ...env, CODEX_HOME: codexHome }, timeout: 10_000, shell: run.shell, windowsHide: true, stdin: "ignore", look: ONLY_READS }, (error, stdout) => {
        if (error?.ran || error?.killed) return resolve(undefined);
        try {
          const report = JSON.parse(String(stdout)) as { automations_enabled: unknown; issues: string[] };
          if (typeof report.automations_enabled !== "boolean") return resolve(undefined);
          // A file that cannot be read turns automations off and is the first issue, in the words `ragon web`
          // uses; off without one, the first issue is that a file says so (doctor.rs).
          const first = report.issues.at(0) ?? "";
          resolve(!report.automations_enabled && first.includes(" could not be read, so what it can restrict is off: ") ? first : null);
        } catch {
          resolve(undefined);
        }
      });
    });
}

/** Refuses to save an automation, or to resume one, that nothing here would ever run. */
function refuseUnrunnable(codexHome: string, method: AutomationHttpMethod, routePath: string, body: unknown, why: string): void {
  if (method === "POST") throw new HttpStatusError(409, `The automation was not saved. ${why}`);
  if (method !== "PATCH" || !isObject(body) || body.status !== "ACTIVE") return;
  const file = loadOne(codexHome, routePath.slice(routePath.lastIndexOf("/") + 1))?.file;
  if (file && file.status !== "ACTIVE") throw new HttpStatusError(409, `The automation was not resumed. ${why}`);
}

function allowedRoute(method: unknown, routePath: unknown, webRoutes: boolean): { method: AutomationHttpMethod; routePath: string; webOnly: boolean } {
  if (method !== "GET" && method !== "POST" && method !== "PATCH" && method !== "DELETE") {
    throw new Error("unsupported automations method");
  }
  if (typeof routePath !== "string") throw new Error("automations path must be a string");
  if (routePath === "/api/automations" && (method === "GET" || method === "POST")) {
    return { method, routePath, webOnly: false };
  }
  const match = /^\/api\/automations\/([A-Za-z0-9_-]{1,128})$/.exec(routePath);
  if (match && match[1] !== "runs" && match[1] !== "reports" && (method === "PATCH" || method === "DELETE")) {
    return { method, routePath, webOnly: false };
  }
  // A machine named `.` or `..` would leave the route once the path is resolved.
  if (webRoutes && !/\/owners\/\.{1,2}\//.test(routePath) && WEB_ROUTES.some(([verb, shape]) => verb === method && shape.test(routePath))) {
    return { method, routePath, webOnly: true };
  }
  throw new Error(`disallowed automations route: ${method} ${routePath}`);
}

/**
 * Answers an `automations/request` IPC call from the desktop window: tries this machine's
 * `ragon web` `/api/automations` first, and falls back to the local `$CODEX_HOME` store when
 * `ragon web` is not running or has no scheduler handler installed (503). `renew` renews the app's own
 * sign-in when `ragon web` wants one (main.ts). A `ragon web` that runs
 * and refuses the app is an error the window shows: an automation written past it could be one its
 * scheduler never runs. Runs and their actions (`WEB_ROUTES`, with `scheduled_view` on) have no local
 * fallback: Apply and Discard change checkouts, and only the scheduler's own code does that.
 * Where nothing runs what the local store holds ({@link notRunHere}), it takes no new automation and
 * resumes none, and its other answers say so in `not_run_here`. The list also names a requirements
 * file that cannot be read there; `askMachine` ({@link machineRequirements}) answers for the machine's.
 */
export async function automationsRequest(
  codexHome: string,
  homeDir: string,
  rawMethod: unknown,
  rawPath: unknown,
  body?: unknown,
  renew?: RenewSignIn,
  platform: NodeJS.Platform = process.platform,
  askMachine: MachineRequirements = async () => undefined,
  checkAccount: () => void = () => {},
): Promise<unknown> {
  const { method, routePath, webOnly } = allowedRoute(rawMethod, rawPath, scheduledViewEnabled(codexHome));
  const session = await localWebSession(codexHome, false, renew);

  if (session) {
    const serialized = body !== undefined ? JSON.stringify(body) : undefined;
    const timeout = /\/(apply|discard|diff)$/.test(routePath) ? GIT_TIMEOUT_MS : undefined;
    try {
      checkAccount();
      let res = await session.request(method, routePath, serialized, timeout);
      if (res.status === 401) {
        const fresh = await localWebSession(codexHome, true, renew);
        if (fresh) {
          checkAccount();
          res = await fresh.request(method, routePath, serialized, timeout);
        }
      }
      if ((webOnly || res.status !== 503) && res.status !== 0) {
        const ok = res.status >= 200 && res.status < 300;
        let parsed: JsonObject = {};
        try {
          parsed = JSON.parse(res.body || "{}") as JsonObject;
        } catch (err) {
          // A refusal may be plain text; an answer may not.
          if (ok) throw err;
        }
        if (ok) return parsed;
        throw new Error(typeof parsed.error === "string" ? parsed.error : `ragon web refused (${res.status})`);
      }
    } catch (err) {
      // Only a refused connection proves the node never saw the request. A POST that timed out or was
      // reset may have been applied, and the local store would create the automation a second time.
      const unsent = err instanceof Error && err.message.includes("ECONNREFUSED");
      const dropped = err instanceof Error && (err.message === "timeout" || err.message.includes("ECONNRESET"));
      if (webOnly ? !unsent : !unsent && !(dropped && method !== "POST")) throw err;
    }
  }

  let why = notRunHere(platform, codexHome);
  const webState = path.join(codexHome, "web");
  // A Mac Web scheduler can leave a recent tick behind when it stops.
  // Homes without Web state, or with the standalone scheduler installed, can still use its tick.
  const standalone = path.join(homeDir, "Library", "LaunchAgents", "ai.dreamference.ragon-automations.plist");
  if (why === null && platform === "darwin" && !fs.existsSync(standalone) && fs.existsSync(path.join(webState, "token"))) {
    const endpoint = runningWebEndpoint(codexHome);
    if (!endpoint || await listenerAbsent(endpoint.port)) why = nothingRunsHere(platform);
  }
  if (webOnly) {
    const ownHome = path.join(homeDir, ".ragon");
    const realHome = (dir: string) => fs.promises.realpath(dir).catch(() => null);
    const isOwnHome = path.resolve(codexHome) === path.resolve(ownHome) ||
      await realHome(codexHome) === (await realHome(ownHome) ?? ownHome);
    if ((platform === "linux" || platform === "darwin") && !isOwnHome) {
      throw new Error("Automation runs need ragon web on this machine: run `ragon web serve` with CODEX_HOME set to this app's home.");
    }
    throw new Error(why ?? WEB_NEEDED);
  }
  if (why) refuseUnrunnable(codexHome, method, routePath, body, why);
  const answer = method === "GET"
    ? localAutomationsRequest(codexHome, homeDir, method, routePath, body)
    : await withStoreLockAsync(codexHome, () => {
      checkAccount();
      return localAutomationsRequest(codexHome, homeDir, method, routePath, body, Date.now(), true);
    });
  if (method !== "GET" || routePath !== "/api/automations") return why ? { ...(answer as JsonObject), not_run_here: why } : answer;
  // The list says an unreadable requirements file before anything else, the user's first, as `ragon web` does (api.rs).
  const own = requirementsFileFault(path.join(codexHome, "requirements.toml"));
  const machine = own ? null : await askMachine(codexHome);
  const fault = own ? `${own.file} could not be read, so what it can restrict is off: ${own.why}` : machine;
  const said = fault ?? [why, machine === undefined ? NOT_ASKED : null].filter(Boolean).join(" ");
  return said ? { ...(answer as JsonObject), not_run_here: said } : answer;
}
