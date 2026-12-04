// The desktop main process's automations bridge (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §3.1–§3.3,
// §4.1, §5, §6.3): forwards `/api/automations` calls to this machine's `ragon web` when it is
// serving automations (waking the node's scheduler immediately), and otherwise applies the same
// store rules directly under `$CODEX_HOME/automations/` and `$CODEX_HOME/ragon-automations/` so a
// Linux client running `ragon-automations.service` without `ragon web` works identically.

import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { parse as parseToml, stringify as stringifyToml } from "smol-toml";

export type AutomationHttpMethod = "GET" | "POST" | "PATCH" | "DELETE";

const DEFAULT_WEB_PORT = 3100;
const LOGIN_CODE_LIFETIME_SECS = 60;
const MAX_ID_LEN = 128;
const MAX_STANDALONE_PROMPT_CHARS = 32_000;
const HEARTBEAT_ENVELOPE_LIMIT = 3_600;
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
  const slug = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 64) || "automation";
  return `${slug}-${crypto.randomBytes(3).toString("hex")}`;
}

export function validateRrule(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return "invalid RRULE: empty rule";
  const lines = trimmed.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
  let ruleLine: string;
  if (lines.length === 1) ruleLine = lines[0];
  else if (lines.length === 2 && lines[0].startsWith("DTSTART")) ruleLine = lines[1];
  else return `invalid RRULE: ${raw}`;
  const body = ruleLine.startsWith("RRULE:") ? ruleLine.slice(6) : ruleLine;
  if (!body) return `invalid RRULE: ${raw}`;
  let sawFreq = false;
  for (const part of body.split(";")) {
    const eq = part.indexOf("=");
    if (eq <= 0 || eq === part.length - 1) return `invalid RRULE: malformed part \`${part}\``;
    const key = part.slice(0, eq);
    const val = part.slice(eq + 1);
    if (key === "FREQ") {
      if (!["MINUTELY", "HOURLY", "DAILY", "WEEKLY", "MONTHLY", "YEARLY"].includes(val)) {
        return `invalid RRULE: unsupported FREQ \`${val}\``;
      }
      sawFreq = true;
    } else if (key === "INTERVAL" || key === "COUNT") {
      const n = Number(val);
      if (!Number.isInteger(n) || n < 1) return `invalid RRULE: ${key} must be a positive integer`;
    } else if (key === "UNTIL") {
      if (val.length < 8) return `invalid RRULE: invalid UNTIL \`${val}\``;
    } else if (key === "WKST") {
      if (!["MO", "TU", "WE", "TH", "FR", "SA", "SU"].includes(val)) return `invalid RRULE: invalid WKST \`${val}\``;
    } else if (key === "BYDAY") {
      for (const item of val.split(",")) {
        if (item.length < 2) return `invalid RRULE: BYDAY \`${item}\` must use MO,TU,WE,TH,FR,SA,SU`;
        const ord = item.slice(0, -2);
        const day = item.slice(-2);
        if (!["MO", "TU", "WE", "TH", "FR", "SA", "SU"].includes(day)) {
          return `invalid RRULE: BYDAY \`${item}\` must use MO,TU,WE,TH,FR,SA,SU`;
        }
        if (ord !== "") {
          const n = Number(ord);
          if (!Number.isInteger(n) || n === 0 || n < -53 || n > 53) return `invalid RRULE: BYDAY ordinal \`${ord}\` out of range`;
        }
      }
    } else if (["BYHOUR", "BYMINUTE", "BYSECOND", "BYMONTH", "BYMONTHDAY", "BYSETPOS"].includes(key)) {
      for (const item of val.split(",")) {
        if (!/^-?\d+$/.test(item)) return `invalid RRULE: invalid ${key} value \`${item}\``;
      }
    } else {
      return `invalid RRULE: unknown part \`${key}\``;
    }
  }
  return sawFreq ? null : `invalid RRULE: missing FREQ in \`${raw}\``;
}

function validateHeartbeatPrompt(id: string, prompt: string): string | null {
  const overhead =
    "<heartbeat>\n<automation_id></automation_id>\n<current_time_iso></current_time_iso>\n<instructions>\n\n</instructions>\n</heartbeat>".length +
    id.length +
    35;
  const lines = prompt === "" ? 0 : prompt.split("\n").length;
  if (overhead + Array.from(prompt).length + lines > HEARTBEAT_ENVELOPE_LIMIT) {
    return `validation error: heartbeat prompt exceeds the ${HEARTBEAT_ENVELOPE_LIMIT}-character envelope`;
  }
  return null;
}

function privateDir(dir: string): void {
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
}

function atomicWrite(target: string, text: string): void {
  privateDir(path.dirname(target));
  const tmp = `${target}.tmp-${process.pid}-${crypto.randomBytes(4).toString("hex")}`;
  fs.writeFileSync(tmp, text, { encoding: "utf8", mode: 0o600 });
  fs.renameSync(tmp, target);
}

/** Acquires a short exclusive lockfile around store mutations (`$CODEX_HOME/ragon-automations/.lock`). */
function withStoreLock<T>(codexHome: string, fn: () => T): T {
  const sidecars = path.join(codexHome, "ragon-automations");
  privateDir(sidecars);
  const guardDir = path.join(sidecars, ".desktop-write.lock");
  const deadline = Date.now() + 5_000;
  let acquired = false;
  while (Date.now() < deadline) {
    try {
      fs.mkdirSync(guardDir, { mode: 0o700 });
      acquired = true;
      break;
    } catch {
      // Wait briefly if another writer in this home is renaming.
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 15);
    }
  }
  try {
    return fn();
  } finally {
    if (acquired) {
      try {
        fs.rmdirSync(guardDir);
      } catch {
        // Ignore cleanup race.
      }
    }
  }
}

function formatTomlScalarOrValue(key: string, value: unknown): string {
  return stringifyToml({ [key]: value }).trimEnd();
}

/**
 * Updates only the top-level keys present in `updates` inside `rawToml`, preserving comments,
 * blank lines, key ordering and unknown keys byte-for-byte (§3.1, §6.3).
 */
export function patchTomlPreservingFormat(rawToml: string, updates: Record<string, unknown>, removals: ReadonlySet<string> = new Set()): string {
  const eol = rawToml.includes("\r\n") ? "\r\n" : "\n";
  const trailingNewline = rawToml.endsWith("\n");
  const lines = rawToml.split(/\r?\n/);
  if (trailingNewline && lines[lines.length - 1] === "") lines.pop();

  const placed = new Set<string>();
  const out: string[] = [];
  let inTable = false;
  let index = 0;

  while (index < lines.length) {
    const line = lines[index];
    const trimmed = line.trim();
    if (/^\[/.test(trimmed)) {
      inTable = true;
      out.push(line);
      index += 1;
      continue;
    }
    if (!inTable) {
      const match = /^([A-Za-z0-9_-]+)\s*=/.exec(trimmed);
      if (match) {
        const key = match[1];
        let end = index + 1;
        // Advance across multi-line arrays or multi-line basic/literal strings when present.
        const rhs = trimmed.slice(match[0].length).trim();
        if (rhs.startsWith('"""') && !rhs.slice(3).includes('"""')) {
          while (end < lines.length && !lines[end].includes('"""')) end += 1;
          if (end < lines.length) end += 1;
        } else if (rhs.startsWith("'''") && !rhs.slice(3).includes("'''")) {
          while (end < lines.length && !lines[end].includes("'''")) end += 1;
          if (end < lines.length) end += 1;
        } else if (rhs.startsWith("[") && !rhs.includes("]")) {
          while (end < lines.length && !lines[end].includes("]")) end += 1;
          if (end < lines.length) end += 1;
        }
        if (removals.has(key)) {
          placed.add(key);
          index = end;
          continue;
        }
        if (Object.prototype.hasOwnProperty.call(updates, key) && updates[key] !== undefined) {
          out.push(...formatTomlScalarOrValue(key, updates[key]).split(/\r?\n/));
          placed.add(key);
          index = end;
          continue;
        }
      }
    }
    out.push(line);
    index += 1;
  }

  const remaining = Object.entries(updates).filter(([key, val]) => !placed.has(key) && !removals.has(key) && val !== undefined);
  if (remaining.length > 0) {
    const firstTable = out.findIndex((line) => /^\[/.test(line.trim()));
    const rendered = remaining.flatMap(([key, val]) => formatTomlScalarOrValue(key, val).split(/\r?\n/));
    if (firstTable < 0) out.push(...rendered);
    else out.splice(firstTable, 0, ...rendered);
  }

  return out.join(eol) + (trailingNewline ? eol : "");
}

function machineName(homeDir: string): string {
  try {
    const id = fs.readFileSync(path.join(homeDir, ".config/dreamference/node-id"), "utf8").trim();
    if (id) return id;
  } catch {
    // Client without a node-id uses hostname.
  }
  return os.hostname() || "local";
}

interface LoadedItem {
  id: string;
  file: JsonObject | null;
  rawToml: string | null;
  sidecar: JsonObject;
  valid: boolean;
  validation_error: string | null;
}

function loadSidecar(codexHome: string, id: string): JsonObject {
  const file = path.join(codexHome, "ragon-automations", id, "ragon.toml");
  try {
    const parsed = parseToml(fs.readFileSync(file, "utf8"));
    return isObject(parsed) ? (parsed as JsonObject) : {};
  } catch {
    return {};
  }
}

function validateSidecar(sidecar: JsonObject): string | null {
  if (sidecar.run_in !== undefined && sidecar.run_in !== "worktree" && sidecar.run_in !== "local") {
    return "validation error: sidecar run_in must be worktree or local";
  }
  if (sidecar.notify !== undefined && !["findings", "always", "never"].includes(String(sidecar.notify))) {
    return "validation error: sidecar notify must be findings, always or never";
  }
  if (sidecar.catch_up !== undefined && sidecar.catch_up !== "once" && sidecar.catch_up !== "skip") {
    return "validation error: sidecar catch_up must be once or skip";
  }
  if (sidecar.max_minutes !== undefined) {
    const n = Number(sidecar.max_minutes);
    if (!Number.isInteger(n) || n < 1 || n > 90) return "validation error: sidecar max_minutes must be 1..90";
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
  if (kind === "heartbeat") {
    if (typeof doc.target_thread_id !== "string" || !doc.target_thread_id.trim()) {
      return { file: null, error: "validation error: heartbeat requires target_thread_id" };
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

function loadOne(codexHome: string, id: string): LoadedItem | null {
  const tomlPath = path.join(codexHome, "automations", id, "automation.toml");
  if (!fs.existsSync(tomlPath)) return null;
  const raw = fs.readFileSync(tomlPath, "utf8");
  const sidecar = loadSidecar(codexHome, id);
  const { file, error } = parseAutomationToml(id, raw);
  return {
    id,
    file,
    rawToml: raw,
    sidecar,
    valid: file !== null && error === null,
    validation_error: error,
  };
}

function listAll(codexHome: string): LoadedItem[] {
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
    .map((id) => loadOne(codexHome, id))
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
  return {
    id: item.id,
    file: item.file,
    sidecar: item.sidecar,
    owner,
    foreign: owner !== machine,
    valid: item.valid,
    validation_error: item.validation_error,
    next_due_ms: nextDue[item.id] ?? null,
  };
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
): unknown {
  const machine = machineName(homeDir);
  if (method === "GET" && routePath === "/api/automations") {
    const nextDue = loadNextDue(codexHome);
    return {
      machine,
      automations: listAll(codexHome).map((item) => viewItem(item, machine, nextDue)),
    };
  }
  if (method === "POST" && routePath === "/api/automations") {
    if (!isObject(body)) throw new HttpStatusError(400, "send an automation as JSON");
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
    if (kind === "cron" && Array.from(prompt).length > MAX_STANDALONE_PROMPT_CHARS) {
      throw new HttpStatusError(400, `the prompt is longer than ${MAX_STANDALONE_PROMPT_CHARS} characters`);
    }
    if (cwds.length > MAX_PROJECTS) throw new HttpStatusError(400, `at most ${MAX_PROJECTS} projects per automation`);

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
      const hbErr = validateHeartbeatPrompt(id, prompt);
      if (hbErr) throw new HttpStatusError(400, hbErr);
    }

    const sidecar: JsonObject = isObject(body.sidecar) ? { ...body.sidecar } : {};
    if (typeof sidecar.node !== "string" || !sidecar.node) sidecar.node = machine;
    const sidecarErr = validateSidecar(sidecar);
    if (sidecarErr) throw new HttpStatusError(400, sidecarErr);

    return withStoreLock(codexHome, () => {
      const existing = listAll(codexHome);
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
        version: 1,
        id,
        kind,
        name,
        prompt,
        status,
        rrule: rrule.startsWith("RRULE:") || rrule.startsWith("DTSTART") ? rrule : `RRULE:${rrule}`,
        cwds,
        ...(typeof body.model === "string" && body.model ? { model: body.model } : {}),
        ...(typeof body.reasoning_effort === "string" && body.reasoning_effort ? { reasoning_effort: body.reasoning_effort } : {}),
        ...(typeof body.target_thread_id === "string" && body.target_thread_id ? { target_thread_id: body.target_thread_id } : {}),
        ...(typeof body.destination === "string" && body.destination ? { destination: body.destination } : {}),
        created_at: nowMs,
        updated_at: nowMs,
        ...(isObject(body.extra) ? body.extra : {}),
      };
      atomicWrite(path.join(codexHome, "automations", id, "automation.toml"), `${stringifyToml(tomlDoc).trimEnd()}\n`);
      atomicWrite(path.join(codexHome, "ragon-automations", id, "ragon.toml"), `${stringifyToml(sidecar).trimEnd()}\n`);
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
      return withStoreLock(codexHome, () => {
        const current = loadOne(codexHome, id);
        if (!current) throw new HttpStatusError(404, `not found: ${id}`);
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
        if (nextKind === "heartbeat" && (body.prompt !== undefined || body.kind !== undefined)) {
          const hbErr = validateHeartbeatPrompt(id, nextPrompt);
          if (hbErr) throw new HttpStatusError(400, hbErr);
        }

        let mergedSidecar: JsonObject | null = null;
        if (body.sidecar !== undefined) {
          if (!isObject(body.sidecar)) throw new HttpStatusError(400, "sidecar must be an object");
          mergedSidecar = { ...current.sidecar, ...body.sidecar };
          const sidecarErr = validateSidecar(mergedSidecar);
          if (sidecarErr) throw new HttpStatusError(400, sidecarErr);
        }

        const nextStatus = typeof body.status === "string" ? body.status : String(current.file.status);
        if (nextStatus !== "ACTIVE" && nextStatus !== "PAUSED") throw new HttpStatusError(400, "status must be ACTIVE or PAUSED");
        const activating = nextStatus === "ACTIVE" && current.file.status !== "ACTIVE";
        if (activating || (nextKind !== current.file.kind && current.file.status === "ACTIVE")) {
          const activeCount = listAll(codexHome).filter(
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
        for (const key of ["kind", "name", "prompt", "status", "rrule", "cwds", "model", "reasoning_effort", "target_thread_id", "destination"]) {
          if (body[key] !== undefined && body[key] !== null) updates[key] = body[key];
        }
        if (isObject(body.extra)) {
          for (const [k, v] of Object.entries(body.extra)) {
            if (!KNOWN_FILE_KEYS.has(k) && v !== null && v !== undefined) updates[k] = v;
          }
        }
        updates.updated_at = nowMs;

        const nextToml = patchTomlPreservingFormat(current.rawToml, updates);
        const checked = parseAutomationToml(id, nextToml);
        if (checked.error) throw new HttpStatusError(400, checked.error);
        atomicWrite(path.join(codexHome, "automations", id, "automation.toml"), nextToml);
        if (mergedSidecar) {
          atomicWrite(path.join(codexHome, "ragon-automations", id, "ragon.toml"), `${stringifyToml(mergedSidecar).trimEnd()}\n`);
        }
        const updated = loadOne(codexHome, id);
        if (!updated) throw new HttpStatusError(500, "could not load updated automation");
        return { automation: viewItem(updated, machine, loadNextDue(codexHome)) };
      });
    }

    if (method === "DELETE") {
      return withStoreLock(codexHome, () => {
        const current = loadOne(codexHome, id);
        if (!current) throw new HttpStatusError(404, `not found: ${id}`);
        const owner = typeof current.sidecar.node === "string" && current.sidecar.node ? current.sidecar.node : machine;
        if (owner !== machine) throw new HttpStatusError(409, `owned by ${owner}`);

        const stamp = `${nowMs}-${crypto.randomBytes(3).toString("hex")}`;
        const trashSlot = path.join(codexHome, "automations-trash", `${id}-${stamp}`);
        privateDir(trashSlot);
        const upstreamDir = path.join(codexHome, "automations", id);
        const sidecarDir = path.join(codexHome, "ragon-automations", id);
        if (fs.existsSync(upstreamDir)) fs.renameSync(upstreamDir, path.join(trashSlot, "automation"));
        if (fs.existsSync(sidecarDir)) fs.renameSync(sidecarDir, path.join(trashSlot, "sidecar"));
        return { deleted: id };
      });
    }
  }

  throw new HttpStatusError(404, "no such automations route");
}

function runningWebPort(codexHome: string): number {
  try {
    const raw = JSON.parse(fs.readFileSync(path.join(codexHome, "web", "server.json"), "utf8")) as JsonObject;
    const port = Number(raw.port);
    if (Number.isInteger(port) && port >= 1 && port <= 65535) return port;
  } catch {
    // Default port when server.json is absent.
  }
  return DEFAULT_WEB_PORT;
}

function issueWebLoginCode(codexHome: string): string {
  const code = crypto.randomBytes(16).toString("hex");
  const hash = crypto.createHash("sha256").update(code, "utf8").digest("hex");
  const expires = Math.floor(Date.now() / 1000) + LOGIN_CODE_LIFETIME_SECS;
  const target = path.join(codexHome, "web", "logins", hash);
  atomicWrite(target, JSON.stringify({ expires }));
  return code;
}

function loopbackRequest(
  port: number,
  method: string,
  routePath: string,
  headers: Record<string, string>,
  body?: string,
): Promise<{ status: number; headers: http.IncomingHttpHeaders; body: string }> {
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        hostname: "127.0.0.1",
        port,
        path: routePath,
        method,
        headers: {
          Host: `127.0.0.1:${port}`,
          Connection: "close",
          ...headers,
          ...(body !== undefined ? { "Content-Length": String(Buffer.byteLength(body, "utf8")) } : {}),
        },
        timeout: 5_000,
      },
      (res) => {
        const chunks: Buffer[] = [];
        res.on("data", (chunk: Buffer) => chunks.push(chunk));
        res.on("end", () => {
          resolve({
            status: res.statusCode ?? 0,
            headers: res.headers,
            body: Buffer.concat(chunks).toString("utf8"),
          });
        });
      },
    );
    req.on("timeout", () => req.destroy(new Error("timeout")));
    req.on("error", reject);
    if (body !== undefined) req.write(body, "utf8");
    req.end();
  });
}

let cachedSession: { codexHome: string; port: number; cookie: string } | null = null;

async function signInLocalWeb(codexHome: string, port: number): Promise<string | null> {
  if (!fs.existsSync(path.join(codexHome, "web", "token"))) return null;
  let code: string;
  try {
    code = issueWebLoginCode(codexHome);
  } catch {
    return null;
  }
  try {
    const res = await loopbackRequest(port, "GET", `/login?code=${code}`, {});
    const rawSetCookie = res.headers["set-cookie"];
    const cookies = Array.isArray(rawSetCookie) ? rawSetCookie : rawSetCookie ? [rawSetCookie] : [];
    const found = cookies.map((entry) => entry.split(";")[0]?.trim() ?? "").find((entry) => entry.includes("="));
    return found || null;
  } catch {
    return null;
  }
}

function allowedRoute(method: unknown, routePath: unknown): { method: AutomationHttpMethod; routePath: string } {
  if (method !== "GET" && method !== "POST" && method !== "PATCH" && method !== "DELETE") {
    throw new Error("unsupported automations method");
  }
  if (typeof routePath !== "string") throw new Error("automations path must be a string");
  if (routePath === "/api/automations" && (method === "GET" || method === "POST")) {
    return { method, routePath };
  }
  const match = /^\/api\/automations\/([A-Za-z0-9_-]{1,128})$/.exec(routePath);
  if (match && match[1] !== "runs" && match[1] !== "reports" && (method === "PATCH" || method === "DELETE")) {
    return { method, routePath };
  }
  throw new Error(`disallowed automations route: ${method} ${routePath}`);
}

/**
 * Answers an `automations/request` IPC call from the desktop window: tries this machine's
 * `ragon web` `/api/automations` first, and falls back to the local `$CODEX_HOME` store when
 * `ragon web` is not running or has no scheduler handler installed (503).
 */
export async function automationsRequest(
  codexHome: string,
  homeDir: string,
  rawMethod: unknown,
  rawPath: unknown,
  body?: unknown,
): Promise<unknown> {
  const { method, routePath } = allowedRoute(rawMethod, rawPath);
  const port = runningWebPort(codexHome);
  let cookie = cachedSession && cachedSession.codexHome === codexHome && cachedSession.port === port ? cachedSession.cookie : null;
  if (!cookie) {
    cookie = await signInLocalWeb(codexHome, port);
    if (cookie) cachedSession = { codexHome, port, cookie };
  }

  if (cookie) {
    const serialized = body !== undefined ? JSON.stringify(body) : undefined;
    const callOnce = (sessionCookie: string) =>
      loopbackRequest(
        port,
        method,
        routePath,
        {
          Cookie: sessionCookie,
          Origin: `http://127.0.0.1:${port}`,
          ...(serialized !== undefined ? { "Content-Type": "application/json" } : {}),
        },
        serialized,
      );
    try {
      let res = await callOnce(cookie);
      if (res.status === 401) {
        cachedSession = null;
        const fresh = await signInLocalWeb(codexHome, port);
        if (fresh) {
          cachedSession = { codexHome, port, cookie: fresh };
          res = await callOnce(fresh);
        }
      }
      if (res.status !== 503 && res.status !== 0 && res.status !== 401) {
        const parsed = JSON.parse(res.body || "{}") as JsonObject;
        if (res.status >= 200 && res.status < 300) return parsed;
        throw new Error(typeof parsed.error === "string" ? parsed.error : `ragon web refused (${res.status})`);
      }
    } catch (err) {
      if (err instanceof Error && !(err.message.includes("ECONNREFUSED") || err.message === "timeout" || err.message.includes("ECONNRESET"))) {
        throw err;
      }
    }
  }

  return localAutomationsRequest(codexHome, homeDir, method, routePath, body);
}
