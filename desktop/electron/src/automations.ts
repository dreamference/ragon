// Scheduled automations in the desktop app (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §§3, 4.1,
// 4.6, 4.7): forwards `/api/automations*` to `ragon web` on loopback (or `RAGON_AUTOMATIONS_API_URL`)
// using the same loopback one-time login code or device cookie as `ragon automations` (`remote.rs`),
// and falls back to the local store under `$CODEX_HOME/{automations,ragon-automations}` when
// `ragon web` is not running (e.g. a client machine running `ragon-automations-serve`). Also counts
// unread inbox items for the tray and polls reports for OS notifications when the app is open
// (silent at `/airgapped on`, §4.7). No Electron import here, so it tests standalone.

import { spawn } from "node:child_process";
import crypto from "node:crypto";
import dns from "node:dns/promises";
import fs from "node:fs";
import fsp from "node:fs/promises";
import http from "node:http";
import net from "node:net";
import path from "node:path";
import { parse as parseToml, stringify as stringifyToml } from "smol-toml";

import { GitError, git } from "./git";
import * as userFs from "./userfs";

export type AutomationHttpMethod = "GET" | "POST" | "PATCH" | "DELETE";

export interface AutomationRequest {
  method: AutomationHttpMethod;
  path: string;
  body?: unknown;
}

export interface AutomationNotification {
  runId: string;
  automationId: string;
  title: string;
  body: string;
  link: string;
}

const ROUTE = "/api/automations";
const ID_RE = /^[A-Za-z0-9_-]{1,128}$/;
const SNAPSHOTS = "refs/ragon/snapshots";
const DIFF_LIMIT = 512 * 1024;
const REPORT_CHARS = 3500;
const LOGIN_CODE_LIFETIME_SECS = 120;
const MAX_ACTIVE_STANDALONE = 50;
const MAX_ACTIVE_HEARTBEATS = 20;
const MAX_STANDALONE_PROMPT_CHARS = 32_000;
const MAX_PROJECTS_PER_AUTOMATION = 10;
const HEARTBEAT_ENVELOPE_LIMIT = 3600;
const DEFAULT_MAX_MINUTES = 30;
const DEFAULT_CATCH_UP_HOURS = 12;
const NO_FINDINGS_SENTINEL = "NO_FINDINGS";

const KNOWN_FILE_KEYS = new Set([
  "version", "id", "kind", "name", "prompt", "status", "rrule", "cwds",
  "model", "reasoning_effort", "target_thread_id", "destination", "created_at", "updated_at",
]);

const KNOWN_RRULE_PARTS = new Set([
  "FREQ", "INTERVAL", "COUNT", "UNTIL", "BYSECOND", "BYMINUTE", "BYHOUR",
  "BYDAY", "BYMONTHDAY", "BYYEARDAY", "BYWEEKNO", "BYMONTH", "BYSETPOS", "WKST",
]);

const VALID_FREQS = new Set(["MINUTELY", "HOURLY", "DAILY", "WEEKLY", "MONTHLY", "YEARLY"]);
const VALID_WEEKDAYS = new Set(["MO", "TU", "WE", "TH", "FR", "SA", "SU"]);

/** Whether `ip` is loopback, private LAN, link-local or NetBird CGNAT (`100.64.0.0/10`, `remote.rs`). */
export function isAllowedNodeIp(rawIp: string): boolean {
  const ip = rawIp.startsWith("::ffff:") ? rawIp.slice(7) : rawIp;
  const family = net.isIP(ip);
  if (family === 4) {
    const parts = ip.split(".").map((n) => Number(n));
    if (parts.length !== 4 || parts.some((n) => !Number.isInteger(n) || n < 0 || n > 255)) return false;
    const [a, b] = parts;
    if (a === 127 || a === 10) return true;
    if (a === 172 && b >= 16 && b <= 31) return true;
    if (a === 192 && b === 168) return true;
    if (a === 169 && b === 254) return true;
    if (a === 100 && b >= 64 && b <= 127) return true;
    return false;
  }
  if (family === 6) {
    const lower = ip.toLowerCase();
    if (lower === "::1") return true;
    const first = parseInt(lower.split(":")[0] || "0", 16);
    if ((first & 0xfe00) === 0xfc00) return true;
    if ((first & 0xffc0) === 0xfe80) return true;
    return false;
  }
  return false;
}

export function isLoopbackIp(rawIp: string): boolean {
  const ip = rawIp.startsWith("::ffff:") ? rawIp.slice(7) : rawIp;
  if (net.isIP(ip) === 4) return ip.startsWith("127.");
  if (net.isIP(ip) === 6) return ip.toLowerCase() === "::1";
  return false;
}

/** Canonical machine name matching `ragon_automations_sched::host::machine_name`. */
export function machineName(home: string, env: NodeJS.ProcessEnv = process.env): string {
  const fromEnv = env.RAGON_AUTOMATIONS_NODE?.trim();
  if (fromEnv) return fromEnv;
  try {
    const raw = fs.readFileSync(path.join(home, ".config", "dreamference", "node-id"), "utf8").trim();
    if (raw) return raw;
  } catch {
    // Client without node-id.
  }
  return "local";
}

function validateId(id: string): void {
  if (!ID_RE.test(id)) throw new ApiError(400, `invalid automation id: ${id}`);
}

export function validateRruleSyntax(raw: string): void {
  const trimmed = raw.trim();
  if (!trimmed) throw new ApiError(400, "invalid RRULE: empty schedule");
  const lines = trimmed.split(/\r?\n/).map((l) => l.trim()).filter(Boolean);
  let rruleLine: string | null = null;
  for (const line of lines) {
    if (line.startsWith("DTSTART")) {
      if (!/^DTSTART(?:;TZID=[^:]+)?:[0-9]{8}T[0-9]{6}Z?$/.test(line)) {
        throw new ApiError(400, `invalid RRULE: malformed DTSTART \`${line}\``);
      }
      continue;
    }
    if (rruleLine !== null) throw new ApiError(400, "invalid RRULE: multiple RRULE lines");
    rruleLine = line.startsWith("RRULE:") ? line.slice(6) : line;
  }
  if (!rruleLine) throw new ApiError(400, "invalid RRULE: missing FREQ");
  let sawFreq = false;
  for (const part of rruleLine.split(";")) {
    if (!part) throw new ApiError(400, "invalid RRULE: empty rule part");
    const eq = part.indexOf("=");
    if (eq <= 0) throw new ApiError(400, `invalid RRULE: malformed part \`${part}\``);
    const key = part.slice(0, eq).toUpperCase();
    const val = part.slice(eq + 1);
    if (!KNOWN_RRULE_PARTS.has(key)) throw new ApiError(400, `invalid RRULE: unknown rule part \`${key}\``);
    if (!val) throw new ApiError(400, `invalid RRULE: empty ${key}`);
    if (key === "FREQ") {
      if (!VALID_FREQS.has(val)) throw new ApiError(400, `invalid RRULE: unsupported FREQ \`${val}\``);
      sawFreq = true;
    } else if (key === "INTERVAL" || key === "COUNT") {
      const n = Number(val);
      if (!/^[0-9]+$/.test(val) || !Number.isInteger(n) || n < 1) {
        throw new ApiError(400, `invalid RRULE: ${key} must be a positive integer (got \`${val}\`)`);
      }
    } else if (key === "BYDAY") {
      for (const token of val.split(",")) {
        const m = /^([+-]?[1-9][0-9]?)?([A-Z]+)$/.exec(token);
        if (!m || !VALID_WEEKDAYS.has(m[2])) {
          throw new ApiError(400, `invalid RRULE: invalid weekday \`${token}\` in BYDAY`);
        }
      }
    }
  }
  if (!sawFreq) throw new ApiError(400, "invalid RRULE: missing FREQ");
}

class ApiError extends Error {
  constructor(readonly status: number, message: string) {
    super(message);
  }
}

async function writePrivateFile(filePath: string, content: string): Promise<void> {
  const dir = path.dirname(filePath);
  await fsp.mkdir(dir, { recursive: true, mode: 0o700 });
  const tmp = path.join(dir, `.${path.basename(filePath)}.${process.pid}.${crypto.randomBytes(6).toString("hex")}.tmp`);
  const handle = await fsp.open(tmp, "wx", 0o600);
  try {
    try {
      await handle.writeFile(content, "utf8");
    } finally {
      await handle.close();
    }
    await fsp.rename(tmp, filePath);
  } catch (err) {
    await fsp.rm(tmp, { force: true });
    throw err;
  }
}

function readCredentialFromDisk(codexHome: string, env: NodeJS.ProcessEnv): { cookie: string; sessionOnly: boolean } | null {
  const rawEnv = env.RAGON_AUTOMATIONS_COOKIE?.trim();
  const limit = 4096;
  if (rawEnv && rawEnv.length > limit) throw new Error("automations cookie exceeds limit");
  const raw = rawEnv || (() => {
    let fd: number;
    try {
      fd = fs.openSync(path.join(codexHome, "web", "device-cookie"),
        fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0) | (fs.constants.O_NONBLOCK ?? 0));
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code === "ENOENT") return "";
      throw err;
    }
    try {
      if (!fs.fstatSync(fd).isFile()) throw new Error("automations cookie requires a regular file");
      const bytes = Buffer.alloc(limit + 1);
      let size = 0;
      while (size < bytes.length) {
        const count = fs.readSync(fd, bytes, size, bytes.length - size, null);
        if (!count) break;
        size += count;
      }
      if (size > limit) throw new Error("automations cookie exceeds limit");
      return bytes.toString("utf8", 0, size).trim();
    } finally {
      fs.closeSync(fd);
    }
  })();
  if (!raw) return null;
  if (raw.includes(";") || /\s/.test(raw)) throw new Error("invalid automations cookie");
  if (raw.startsWith("ragon_device=")) return { cookie: raw, sessionOnly: false };
  if (raw.startsWith("ragon_session=")) return { cookie: raw, sessionOnly: true };
  if (!rawEnv && !raw.includes("=")) return { cookie: `ragon_device=${raw}`, sessionOnly: false };
  throw new Error("invalid automations cookie");
}

async function issueLoopbackLoginCode(webStateDir: string): Promise<string> {
  const code = crypto.randomBytes(16).toString("hex");
  const hash = crypto.createHash("sha256").update(code, "utf8").digest("hex");
  const loginsDir = path.join(webStateDir, "logins");
  await fsp.mkdir(loginsDir, { recursive: true, mode: 0o700 });
  const expires = Math.floor(Date.now() / 1000) + LOGIN_CODE_LIFETIME_SECS;
  await writePrivateFile(path.join(loginsDir, hash), JSON.stringify({ expires }));
  return code;
}

interface RawHttpReply {
  status: number;
  headers: http.IncomingHttpHeaders;
  bodyText: string;
}

function rawHttpRequest(options: {
  ip: string;
  port: number;
  authority: string;
  method: string;
  path: string;
  cookie?: string | null;
  bodyText?: string;
}): Promise<RawHttpReply> {
  return new Promise((resolve, reject) => {
    const payload = options.bodyText !== undefined ? Buffer.from(options.bodyText, "utf8") : Buffer.alloc(0);
    const headers: Record<string, string> = {
      Host: options.authority,
      Origin: `http://${options.authority}`,
      Accept: "application/json",
      Connection: "close",
    };
    if (options.cookie) headers.Cookie = options.cookie;
    if (payload.length > 0 || options.method === "POST" || options.method === "PATCH") {
      headers["Content-Type"] = "application/json";
      headers["Content-Length"] = String(payload.length);
    }
    const req = http.request(
      { host: options.ip, port: options.port, method: options.method, path: options.path, headers, timeout: 5000 },
      (res) => {
        const remote = res.socket?.remoteAddress;
        if (remote && !isAllowedNodeIp(remote)) {
          req.destroy();
          return reject(new Error(`refusing response from non-local/non-LAN address ${remote}`));
        }
        const chunks: Buffer[] = [];
        let total = 0;
        res.on("data", (chunk: Buffer) => {
          total += chunk.length;
          if (total > 8 * 1024 * 1024) {
            req.destroy();
            reject(new Error("automations HTTP response exceeded 8 MiB"));
            return;
          }
          chunks.push(chunk);
        });
        res.on("end", () => {
          resolve({ status: res.statusCode ?? 500, headers: res.headers, bodyText: Buffer.concat(chunks).toString("utf8") });
        });
      },
    );
    req.on("timeout", () => req.destroy(Object.assign(new Error("automations HTTP timeout"), { code: "ETIMEDOUT" })));
    req.on("error", reject);
    if (payload.length > 0) req.write(payload);
    req.end();
  });
}

let cachedSessionCookie: { home: string; authority: string; cookie: string } | null = null;

export type AutomationsWebTransport = (
  codexHome: string,
  req: AutomationRequest,
  env: NodeJS.ProcessEnv,
) => Promise<{ handled: false } | { handled: true; status: number; body: unknown }>;

async function tryWebRequest(
  codexHome: string,
  req: AutomationRequest,
  env: NodeJS.ProcessEnv,
  desktopNotifier = false,
): Promise<{ handled: false } | { handled: true; status: number; body: unknown }> {
  const explicitUrl = env.RAGON_AUTOMATIONS_API_URL?.trim();
  const port = Number(env.RAGON_WEB_PORT || 3100) || 3100;
  let host = "127.0.0.1";
  let targetPort = port;
  let authority = `127.0.0.1:${port}`;
  let isLoopback = true;

  if (explicitUrl) {
    let parsed: URL;
    try {
      parsed = new URL(explicitUrl);
    } catch {
      throw new Error("invalid RAGON_AUTOMATIONS_API_URL");
    }
    if (parsed.protocol !== "http:" || parsed.username || parsed.password || (parsed.pathname !== "/" && parsed.pathname !== "")) {
      throw new Error("RAGON_AUTOMATIONS_API_URL must be http://host[:port]");
    }
    host = parsed.hostname.replace(/^\[|\]$/g, "");
    targetPort = parsed.port ? Number(parsed.port) : 3100;
    authority = parsed.host;
    isLoopback = host.toLowerCase() === "localhost" || isLoopbackIp(host);
  }

  let resolvedIp = host;
  if (net.isIP(host) === 0) {
    try {
      const addrs = await dns.lookup(host, { all: true });
      if (!addrs.length) throw new Error(`could not resolve ${host}`);
      for (const entry of addrs) {
        if (!isAllowedNodeIp(entry.address)) {
          throw new Error(`refusing to connect to ${host} (${entry.address}): automations talk only to loopback, LAN or overlay nodes`);
        }
      }
      resolvedIp = addrs[0].address;
    } catch (err) {
      if (explicitUrl) throw err;
      return { handled: false };
    }
  } else if (!isAllowedNodeIp(host)) {
    throw new Error(`refusing to connect to ${host}: automations talk only to loopback, LAN or overlay nodes`);
  }

  // Only the main-process notifier uses the local owner login. A device cookie on disk
  // remains a device credential for normal requests and for every off-machine connection.
  const ownerLogin = desktopNotifier && isLoopback && isLoopbackIp(resolvedIp);
  const diskCred = ownerLogin ? null : readCredentialFromDisk(codexHome, env);
  if (diskCred?.sessionOnly && !isLoopbackIp(resolvedIp)) {
    throw new Error("session cookies require a verified loopback peer");
  }

  const obtainCookie = async (forceRefresh: boolean): Promise<string | null> => {
    if (diskCred) return diskCred.cookie;
    if (!isLoopback || !isLoopbackIp(resolvedIp)) return null;
    if (!forceRefresh && cachedSessionCookie?.home === codexHome && cachedSessionCookie.authority === authority) {
      return cachedSessionCookie.cookie;
    }
    const webState = path.join(codexHome, "web");
    if (!(await userFs.isDirectory(webState))) return null;
    const code = await issueLoopbackLoginCode(webState);
    const loginReply = await rawHttpRequest({
      ip: resolvedIp,
      port: targetPort,
      authority,
      method: "GET",
      path: `/login?code=${code}`,
    });
    if (loginReply.status !== 303) return null;
    const rawSetCookie = loginReply.headers["set-cookie"];
    const cookies = Array.isArray(rawSetCookie) ? rawSetCookie : rawSetCookie ? [rawSetCookie] : [];
    for (const header of cookies) {
      const pair = header.split(";")[0]?.trim() ?? "";
      if (pair.startsWith("ragon_session=")) {
        cachedSessionCookie = { home: codexHome, authority, cookie: pair };
        return pair;
      }
    }
    return null;
  };

  const bodyText = req.body !== undefined ? JSON.stringify(req.body) : undefined;
  for (const attempt of [0, 1]) {
    let cookie: string | null = null;
    try {
      cookie = await obtainCookie(attempt > 0);
      const reply = await rawHttpRequest({
        ip: resolvedIp,
        port: targetPort,
        authority,
        method: req.method,
        path: req.path,
        cookie,
        bodyText,
      });
      if (reply.status === 401 && attempt === 0 && !diskCred && isLoopback) {
        cachedSessionCookie = null;
        continue;
      }
      let parsedBody: unknown = null;
      try {
        parsedBody = reply.bodyText ? JSON.parse(reply.bodyText) : null;
      } catch {
        if (reply.status >= 200 && reply.status < 300) throw new Error("invalid JSON response from ragon web");
      }
      return { handled: true, status: reply.status, body: parsedBody };
    } catch (err) {
      const code = (err as NodeJS.ErrnoException)?.code;
      if (!explicitUrl && (code === "ECONNREFUSED" || code === "ECONNRESET" || code === "ETIMEDOUT" || code === "EHOSTUNREACH")) {
        return { handled: false };
      }
      throw err;
    }
  }
  return { handled: false };
}

// -- Local Store & Git Fallback ---------------------------------------------------------------

interface AutomationFileModel {
  version: number;
  id: string;
  kind: "cron" | "heartbeat";
  name: string;
  prompt: string;
  status: "ACTIVE" | "PAUSED";
  rrule: string;
  cwds: string[];
  model?: string;
  reasoning_effort?: string;
  target_thread_id?: string;
  destination?: string;
  created_at: number;
  updated_at: number;
  extra: Record<string, unknown>;
}

interface SidecarModel {
  node?: string;
  run_in?: "worktree" | "local";
  catch_up?: "once" | "skip";
  catch_up_hours?: number;
  notify?: "findings" | "always" | "never";
  bridge?: boolean;
  max_minutes?: number;
  kind?: "night";
  role?: "window" | "template";
  window_end?: string;
  test?: string;
  best_of?: number;
  anchor?: string;
  last_queued?: string;
  placement?: "node" | "computer";
  placed_from?: string;
}

interface LoadedLocalAutomation {
  id: string;
  file: AutomationFileModel | null;
  rawToml: string | null;
  sidecar: SidecarModel;
  validation_error: string | null;
}

export interface LocalRunRecord {
  run_id: string;
  automation_id: string;
  scheduled_at_ms: number;
  started_at_ms?: number;
  ended_at_ms?: number;
  state: string;
  machine?: string;
  thread_id?: string;
  worktree?: string | null;
  branch?: string | null;
  diff_stat?: string;
  final_message?: string;
  error?: string;
  sandbox?: string;
  approval_policy?: string;
  findings: boolean;
  read: boolean;
  archived: boolean;
  pinned: boolean;
  skip_reason?: string;
  night_task_id?: string;
}

function makeSlugId(name: string): string {
  const slug = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 64) || "automation";
  return `${slug}-${crypto.randomBytes(3).toString("hex")}`;
}

function makeRunId(nowMs: number): string {
  return `run-${nowMs}-${crypto.randomBytes(3).toString("hex")}`;
}

function validateSidecar(sidecar: SidecarModel): void {
  if (sidecar.placement !== undefined && sidecar.placement !== "node" && sidecar.placement !== "computer") {
    throw new ApiError(400, "sidecar: placement must be node or computer");
  }
  if (sidecar.run_in !== undefined && sidecar.run_in !== "worktree" && sidecar.run_in !== "local") {
    throw new ApiError(400, "sidecar: run_in must be worktree or local");
  }
  if (sidecar.catch_up !== undefined && sidecar.catch_up !== "once" && sidecar.catch_up !== "skip") {
    throw new ApiError(400, "sidecar: catch_up must be once or skip");
  }
  if (sidecar.notify !== undefined && !["findings", "always", "never"].includes(sidecar.notify)) {
    throw new ApiError(400, "sidecar: notify must be findings, always or never");
  }
  if (sidecar.bridge !== undefined && typeof sidecar.bridge !== "boolean") {
    throw new ApiError(400, "sidecar: bridge must be true or false");
  }
  if (sidecar.max_minutes !== undefined) {
    if (!Number.isInteger(sidecar.max_minutes) || sidecar.max_minutes < 1 || sidecar.max_minutes > 90) {
      throw new ApiError(400, "sidecar: max_minutes must be 1..90");
    }
  }
  if (sidecar.catch_up_hours !== undefined) {
    if (!Number.isInteger(sidecar.catch_up_hours) || sidecar.catch_up_hours < 1 || sidecar.catch_up_hours > 168) {
      throw new ApiError(400, "sidecar: catch_up_hours must be 1..168");
    }
  }
}

function validateHeartbeatEnvelope(id: string, prompt: string): void {
  const approx = `<heartbeat>\n<automation_id>${id}</automation_id>\n<current_time_iso>2026-01-01T00:00:00Z</current_time_iso>\n<instructions>\n${prompt}\n</instructions>\n</heartbeat>`;
  if ([...approx].length > HEARTBEAT_ENVELOPE_LIMIT) {
    throw new ApiError(400, `heartbeat prompt exceeds the ${HEARTBEAT_ENVELOPE_LIMIT}-character envelope limit`);
  }
}

function parseAutomationFile(expectedId: string, raw: string): { file: AutomationFileModel | null; error: string | null } {
  try {
    const doc = parseToml(raw) as Record<string, unknown>;
    const version = typeof doc.version === "number" ? doc.version : 1;
    const id = typeof doc.id === "string" ? doc.id : expectedId;
    const kind = doc.kind === "cron" || doc.kind === "heartbeat" ? doc.kind : null;
    const name = typeof doc.name === "string" ? doc.name : "";
    const prompt = typeof doc.prompt === "string" ? doc.prompt : "";
    const status = doc.status === "ACTIVE" || doc.status === "PAUSED" ? doc.status : null;
    const rrule = typeof doc.rrule === "string" ? doc.rrule : "";
    const cwds = Array.isArray(doc.cwds) && doc.cwds.every((c) => typeof c === "string") ? (doc.cwds as string[]) : [];
    const createdAt = typeof doc.created_at === "number" ? doc.created_at : 0;
    const updatedAt = typeof doc.updated_at === "number" ? doc.updated_at : createdAt;
    const extra: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(doc)) {
      if (!KNOWN_FILE_KEYS.has(k)) extra[k] = v;
    }
    const file: AutomationFileModel = {
      version,
      id,
      kind: kind ?? "cron",
      name,
      prompt,
      status: status ?? "PAUSED",
      rrule,
      cwds,
      ...(typeof doc.model === "string" ? { model: doc.model } : {}),
      ...(typeof doc.reasoning_effort === "string" ? { reasoning_effort: doc.reasoning_effort } : {}),
      ...(typeof doc.target_thread_id === "string" ? { target_thread_id: doc.target_thread_id } : {}),
      ...(typeof doc.destination === "string" ? { destination: doc.destination } : {}),
      created_at: createdAt,
      updated_at: updatedAt,
      extra,
    };
    if (version !== 1) return { file, error: `unsupported version ${version}` };
    if (id !== expectedId || !ID_RE.test(id)) return { file, error: `mismatched or invalid id \`${id}\`` };
    if (!kind) return { file, error: "kind must be cron or heartbeat" };
    if (!status) return { file, error: "status must be ACTIVE or PAUSED" };
    if (!name.trim()) return { file, error: "name must not be empty" };
    if (!prompt.trim()) return { file, error: "prompt must not be empty" };
    validateRruleSyntax(rrule);
    if (kind === "heartbeat") {
      if (!file.target_thread_id) return { file, error: "heartbeat requires target_thread_id" };
      validateHeartbeatEnvelope(id, prompt);
    }
    return { file, error: null };
  } catch (err) {
    return { file: null, error: (err as Error).message };
  }
}

function serializeAutomationToml(file: AutomationFileModel, previousRaw: string | null): string {
  const baseObj: Record<string, unknown> = {};
  if (previousRaw) {
    try {
      Object.assign(baseObj, parseToml(previousRaw));
    } catch {
      // Unparseable previous content is not patched.
    }
  }
  const ordered: Record<string, unknown> = {
    version: file.version,
    id: file.id,
    kind: file.kind,
    name: file.name,
    prompt: file.prompt,
    status: file.status,
    rrule: file.rrule,
    cwds: file.cwds,
  };
  if (file.model !== undefined) ordered.model = file.model;
  if (file.reasoning_effort !== undefined) ordered.reasoning_effort = file.reasoning_effort;
  if (file.target_thread_id !== undefined) ordered.target_thread_id = file.target_thread_id;
  if (file.destination !== undefined) ordered.destination = file.destination;
  ordered.created_at = file.created_at;
  ordered.updated_at = file.updated_at;
  for (const [k, v] of Object.entries(baseObj)) {
    if (!KNOWN_FILE_KEYS.has(k) && !(k in file.extra)) ordered[k] = v;
  }
  for (const [k, v] of Object.entries(file.extra)) {
    if (v !== undefined && v !== null) ordered[k] = v;
  }
  const commentLines = previousRaw
    ? previousRaw.split(/\r?\n/).filter((line) => line.trim().startsWith("#"))
    : [];
  const body = stringifyToml(ordered).trimEnd() + "\n";
  return commentLines.length ? `${commentLines.join("\n")}\n${body}` : body;
}

function loadSidecar(codexHome: string, id: string): SidecarModel {
  try {
    const raw = fs.readFileSync(path.join(codexHome, "ragon-automations", id, "ragon.toml"), "utf8");
    return parseToml(raw) as SidecarModel;
  } catch {
    return {};
  }
}

function loadSchedulerNextDue(codexHome: string): Record<string, number | null> {
  try {
    const raw = JSON.parse(fs.readFileSync(path.join(codexHome, "ragon-automations", "scheduler.json"), "utf8")) as {
      next_due_ms?: Record<string, number | null>;
    };
    return raw.next_due_ms ?? {};
  } catch {
    return {};
  }
}

function loadAutomation(codexHome: string, id: string): LoadedLocalAutomation | null {
  if (!ID_RE.test(id)) return null;
  const tomlPath = path.join(codexHome, "automations", id, "automation.toml");
  let raw: string;
  try {
    const stat = fs.lstatSync(tomlPath);
    if (!stat.isFile() || stat.isSymbolicLink()) return null;
    raw = fs.readFileSync(tomlPath, "utf8");
  } catch {
    return null;
  }
  const parsed = parseAutomationFile(id, raw);
  return {
    id,
    file: parsed.file,
    rawToml: raw,
    sidecar: loadSidecar(codexHome, id),
    validation_error: parsed.error,
  };
}

function listLocalAutomations(codexHome: string): LoadedLocalAutomation[] {
  const root = path.join(codexHome, "automations");
  let names: string[];
  try {
    names = fs.readdirSync(root).sort();
  } catch {
    return [];
  }
  const out: LoadedLocalAutomation[] = [];
  for (const name of names) {
    if (name.startsWith(".") || !ID_RE.test(name)) continue;
    const loaded = loadAutomation(codexHome, name);
    if (loaded) out.push(loaded);
  }
  return out;
}

function toAutomationView(item: LoadedLocalAutomation, machine: string, nextDue: Record<string, number | null>) {
  const owner = item.sidecar.node || machine;
  return {
    id: item.id,
    file: item.file,
    sidecar: item.sidecar,
    owner,
    foreign: owner !== machine,
    valid: item.file !== null && item.validation_error === null,
    validation_error: item.validation_error,
    next_due_ms: nextDue[item.id] ?? null,
  };
}

function stampOfRun(record: LocalRunRecord): number {
  return record.ended_at_ms ?? record.started_at_ms ?? record.scheduled_at_ms;
}

function listPersistedLocalRuns(codexHome: string): LocalRunRecord[] {
  const sidecarsRoot = path.join(codexHome, "ragon-automations");
  let ids: string[];
  try {
    ids = fs.readdirSync(sidecarsRoot);
  } catch {
    return [];
  }
  const runs: LocalRunRecord[] = [];
  for (const id of ids) {
    if (id.startsWith(".") || !ID_RE.test(id)) continue;
    const runsDir = path.join(sidecarsRoot, id, "runs");
    let files: string[];
    try {
      files = fs.readdirSync(runsDir).filter((f) => f.endsWith(".json"));
    } catch {
      continue;
    }
    for (const file of files) {
      try {
        const rec = JSON.parse(fs.readFileSync(path.join(runsDir, file), "utf8")) as LocalRunRecord;
        if (!rec || typeof rec.run_id !== "string" || typeof rec.automation_id !== "string") continue;
        // A record must name the folder and file it sits in; an edited one is skipped.
        if (!ID_RE.test(rec.run_id) || !ID_RE.test(rec.automation_id)) continue;
        if (rec.automation_id !== id || file !== `${rec.run_id}.json`) continue;
        runs.push(rec);
      } catch {
        // Ignore partial or invalid record.
      }
    }
  }
  return runs;
}

function readNightTaskJson(
  codexHome: string,
  taskId: string,
  includeArchive: boolean,
): { parsed: Record<string, unknown>; mtimeMs: number } | null {
  if (!ID_RE.test(taskId)) return null;
  const night = path.join(codexHome, "night");
  const primary = path.join(night, "tasks", `${taskId}.json`);
  const archivePath = path.join(night, "archive", "tasks", `${taskId}.json`);
  const target = fs.existsSync(primary) ? primary : includeArchive && fs.existsSync(archivePath) ? archivePath : null;
  if (!target) return null;
  try {
    const stat = fs.statSync(target);
    const parsed = JSON.parse(fs.readFileSync(target, "utf8")) as Record<string, unknown>;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
    return { parsed, mtimeMs: Math.floor(stat.mtimeMs) };
  } catch {
    return null;
  }
}

function parseHistoryMs(parsed: Record<string, unknown>, wantedStatus?: string): number | null {
  if (!Array.isArray(parsed.history)) return null;
  const items = wantedStatus ? parsed.history : [...parsed.history].reverse();
  for (const entry of items) {
    if (!entry || typeof entry !== "object") continue;
    const rec = entry as Record<string, unknown>;
    if (wantedStatus && rec.status !== wantedStatus) continue;
    if (typeof rec.at === "string") {
      const ms = Date.parse(rec.at);
      if (!Number.isNaN(ms)) return ms;
    }
  }
  return null;
}

function nightSessionFromLogs(nightDir: string, taskId: string, chosen: number | null): string | undefined {
  const logsDir = path.join(nightDir, "logs");
  const candidates = chosen ? [path.join(logsDir, `${taskId}-a${chosen}.jsonl`), path.join(logsDir, `${taskId}.jsonl`)] : [path.join(logsDir, `${taskId}.jsonl`)];
  for (const file of candidates) {
    try {
      const lines = fs.readFileSync(file, "utf8").split(/\r?\n/);
      for (const line of lines) {
        if (!line.includes("thread.started")) continue;
        const ev = JSON.parse(line) as Record<string, unknown>;
        if (ev.type === "thread.started" && typeof ev.thread_id === "string" && ev.thread_id.trim()) {
          return ev.thread_id.trim();
        }
      }
    } catch {
      // Ignore missing or unreadable log.
    }
  }
  return undefined;
}

function nightLastMessageFromLogs(nightDir: string, taskId: string, chosen: number | null): string | undefined {
  const logsDir = path.join(nightDir, "logs");
  const candidates = chosen ? [path.join(logsDir, `${taskId}-a${chosen}.last.txt`), path.join(logsDir, `${taskId}.last.txt`)] : [path.join(logsDir, `${taskId}.last.txt`)];
  for (const file of candidates) {
    try {
      const trimmed = fs.readFileSync(file, "utf8").trim();
      if (trimmed) return trimmed;
    } catch {
      // Ignore missing or unreadable message file.
    }
  }
  return undefined;
}

function synthesizeNightRunForTask(codexHome: string, taskId: string, machine = "local"): LocalRunRecord | null {
  const loaded = readNightTaskJson(codexHome, taskId, false);
  if (!loaded) return null;
  const { parsed, mtimeMs } = loaded;
  const rawId = typeof parsed.id === "string" && parsed.id.trim() ? parsed.id.trim() : taskId;
  if (rawId !== taskId || !ID_RE.test(taskId)) return null;
  const status = typeof parsed.status === "string" ? parsed.status : "";
  if (!status || status === "queued" || status === "running") return null;

  const result = parsed.result && typeof parsed.result === "object" ? (parsed.result as Record<string, unknown>) : {};
  let state = "failed";
  let findings = true;
  let errorMsg: string | undefined;
  let skipReason: string | undefined;
  if (status === "done") {
    state = "done";
    findings = true;
  } else if (status === "no-change") {
    state = "done";
    findings = false;
  } else if (status === "cancelled" || status === "cancel-requested") {
    state = "skipped";
    findings = false;
    skipReason = "cancelled";
  } else if (status === "interrupted") {
    state = "timed_out";
    findings = true;
    errorMsg = "interrupted at window end";
  } else if (status === "stalled") {
    state = "failed";
    findings = true;
    errorMsg = "stalled";
  } else {
    const hint = (typeof result.hint === "string" && result.hint.trim()) || (typeof result.error === "string" && result.error.trim()) || status;
    state = "failed";
    findings = true;
    errorMsg = String(hint);
  }

  const dropped = parsed.decision === "dropped";
  const schedMs = parseHistoryMs(parsed, "queued") ?? parseHistoryMs(parsed) ?? mtimeMs;
  const startMs = parseHistoryMs(parsed, "running") ?? schedMs;
  const endMs = parseHistoryMs(parsed) ?? Math.max(mtimeMs, startMs);
  const bestOf = result.best_of && typeof result.best_of === "object" ? (result.best_of as Record<string, unknown>) : null;
  const chosen = bestOf && typeof bestOf.chosen === "number" && Number.isInteger(bestOf.chosen) && bestOf.chosen >= 1 ? bestOf.chosen : null;

  const nightDir = path.join(codexHome, "night");
  const sessionRaw = (typeof parsed.session === "string" && parsed.session.trim()) || (typeof result.session === "string" && result.session.trim());
  const threadId = sessionRaw ? String(sessionRaw).trim() : nightSessionFromLogs(nightDir, taskId, chosen);
  const wtDir = path.join(nightDir, "worktrees", taskId);
  const worktree = (() => {
    try {
      return fs.statSync(wtDir).isDirectory() ? wtDir : undefined;
    } catch {
      return undefined;
    }
  })();
  const branchRaw = (typeof result.branch === "string" && result.branch) || (typeof parsed.branch === "string" && parsed.branch) || "";
  const branch = status === "done" && !dropped && isNightBranch(branchRaw) ? branchRaw : undefined;
  const diffStat = typeof result.diff_stat === "string" && result.diff_stat.trim() ? result.diff_stat.trim() : undefined;
  const lastMsg = typeof result.last_message === "string" && result.last_message.trim()
    ? result.last_message.trim()
    : nightLastMessageFromLogs(nightDir, taskId, chosen);
  const taskText = typeof parsed.task === "string" ? parsed.task.trim() : "";
  const finalMessage = lastMsg || `${taskText} (${status})`.trim() || undefined;
  const runId = `night-${taskId}`.slice(0, 128);
  if (!ID_RE.test(runId)) return null;

  return {
    run_id: runId,
    automation_id: "night-shift",
    scheduled_at_ms: schedMs,
    started_at_ms: startMs,
    ended_at_ms: endMs,
    state,
    machine,
    ...(threadId ? { thread_id: threadId } : {}),
    ...(worktree ? { worktree } : {}),
    ...(branch ? { branch } : {}),
    ...(diffStat ? { diff_stat: diffStat } : {}),
    ...(finalMessage ? { final_message: finalMessage } : {}),
    ...(errorMsg ? { error: errorMsg } : {}),
    sandbox: "workspace-write",
    approval_policy: "never",
    findings,
    read: false,
    archived: !findings || dropped,
    pinned: false,
    ...(skipReason ? { skip_reason: skipReason } : {}),
    night_task_id: taskId,
  };
}

function synthesizeLegacyNightRuns(codexHome: string, existing: readonly LocalRunRecord[], machine = "local"): LocalRunRecord[] {
  const tasksDir = path.join(codexHome, "night", "tasks");
  let names: string[];
  try {
    names = fs.readdirSync(tasksDir).filter((n) => n.endsWith(".json")).sort();
  } catch {
    return [];
  }
  const out: LocalRunRecord[] = [];
  for (const name of names) {
    const taskId = name.slice(0, -5);
    const expectedRunId = `night-${taskId}`.slice(0, 128);
    if (existing.some((r) => r.night_task_id === taskId || r.run_id === expectedRunId)) continue;
    const rec = synthesizeNightRunForTask(codexHome, taskId, machine);
    if (rec) out.push(rec);
  }
  return out;
}

function enrichLocalRun(codexHome: string, record: LocalRunRecord): Record<string, unknown> {
  const out: Record<string, unknown> = { ...record };
  if (record.night_task_id) {
    const loaded = readNightTaskJson(codexHome, record.night_task_id, true);
    if (loaded) {
      if (typeof loaded.parsed.repo === "string" && loaded.parsed.repo) out.night_repo = loaded.parsed.repo;
      if (typeof loaded.parsed.task === "string" && loaded.parsed.task.trim()) out.night_task = loaded.parsed.task;
    }
  }
  return out;
}

export function listLocalRuns(codexHome: string, afterMs?: number | null, machine = "local"): LocalRunRecord[] {
  const runs = listPersistedLocalRuns(codexHome);
  runs.push(...synthesizeLegacyNightRuns(codexHome, runs, machine));
  const filtered = afterMs !== undefined && afterMs !== null ? runs.filter((rec) => stampOfRun(rec) > afterMs) : runs;
  return filtered.sort((a, b) => stampOfRun(b) - stampOfRun(a) || b.run_id.localeCompare(a.run_id));
}

function findLocalRun(codexHome: string, runId: string, machine = "local"): LocalRunRecord | null {
  validateId(runId);
  const persisted = listPersistedLocalRuns(codexHome).find((r) => r.run_id === runId);
  if (persisted) return persisted;
  if (runId.startsWith("night-")) {
    return synthesizeNightRunForTask(codexHome, runId.slice("night-".length), machine);
  }
  return null;
}

async function saveLocalRun(codexHome: string, record: LocalRunRecord): Promise<void> {
  validateId(record.automation_id);
  validateId(record.run_id);
  const clean: LocalRunRecord = {
    run_id: record.run_id,
    automation_id: record.automation_id,
    scheduled_at_ms: record.scheduled_at_ms,
    ...(record.started_at_ms !== undefined ? { started_at_ms: record.started_at_ms } : {}),
    ...(record.ended_at_ms !== undefined ? { ended_at_ms: record.ended_at_ms } : {}),
    state: record.state,
    ...(record.machine !== undefined ? { machine: record.machine } : {}),
    ...(record.thread_id !== undefined ? { thread_id: record.thread_id } : {}),
    ...(record.worktree !== undefined ? { worktree: record.worktree } : {}),
    ...(record.branch !== undefined ? { branch: record.branch } : {}),
    ...(record.diff_stat !== undefined ? { diff_stat: record.diff_stat } : {}),
    ...(record.final_message !== undefined ? { final_message: record.final_message } : {}),
    ...(record.error !== undefined ? { error: record.error } : {}),
    ...(record.sandbox !== undefined ? { sandbox: record.sandbox } : {}),
    ...(record.approval_policy !== undefined ? { approval_policy: record.approval_policy } : {}),
    findings: record.findings,
    read: record.read,
    archived: record.archived,
    pinned: record.pinned,
    ...(record.skip_reason !== undefined ? { skip_reason: record.skip_reason } : {}),
    ...(record.night_task_id !== undefined ? { night_task_id: record.night_task_id } : {}),
  };
  const filePath = path.join(codexHome, "ragon-automations", clean.automation_id, "runs", `${clean.run_id}.json`);
  await writePrivateFile(filePath, `${JSON.stringify(clean, null, 2)}\n`);
}

/** Whether a run record belongs in Scheduled's Inbox (§4.5, §4.6). */
export function isLocalInboxRun(record: LocalRunRecord): boolean {
  if (record.archived) return false;
  if (record.state === "starting" || record.state === "running") return false;
  return Boolean(record.findings) || record.state === "needs_approval" || record.state === "skipped";
}

/** Unread inbox items in `$CODEX_HOME/ragon-automations`, excluding Night Shift task ids already counted by `nightUnread`. */
export function unreadAutomationInboxCount(codexHome: string, countedNightTaskIds: ReadonlySet<string> = new Set()): number {
  let count = 0;
  for (const run of listPersistedLocalRuns(codexHome)) {
    if (!isLocalInboxRun(run) || run.read) continue;
    if (run.night_task_id && countedNightTaskIds.has(run.night_task_id)) continue;
    count += 1;
  }
  return count;
}

/**
 * Unified Scheduled inbox unread count for the system tray (§4.6, §4.8): counts unread Inbox runs
 * across both persisted automation/Night Shift run records and legacy `night/tasks/` results
 * without double-counting, while respecting `nightSeen` and `nightRead` window preferences.
 */
export function scheduledTrayUnreadCount(codexHome: string, prefs: Record<string, unknown> = {}): number {
  const seenMs = typeof prefs.nightSeen === "string" && prefs.nightSeen ? Date.parse(prefs.nightSeen) : Number.NaN;
  const nightReadSet = new Set(Array.isArray(prefs.nightRead) ? prefs.nightRead.filter((v): v is string => typeof v === "string") : []);
  const markedInNightPrefs = (taskId: string | undefined, stampMs: number): boolean => {
    if (!taskId) return false;
    if (nightReadSet.has(taskId)) return true;
    return !Number.isNaN(seenMs) && stampMs <= seenMs;
  };

  let count = 0;
  for (const run of listLocalRuns(codexHome)) {
    if (!isLocalInboxRun(run) || run.read) continue;
    if (markedInNightPrefs(run.night_task_id, stampOfRun(run))) continue;
    count += 1;
  }
  return count;
}

async function mainWorktreeOf(wt: string): Promise<string | null> {
  try {
    const out = await git(wt, ["worktree", "list", "--porcelain", "-z"]);
    const first = out.split("\0\0")[0] ?? "";
    const line = first.split("\0").find((f) => f.startsWith("worktree "));
    return line ? await userFs.realPath(line.slice("worktree ".length)) : null;
  } catch {
    return null;
  }
}

async function gitTopLevel(dir: string): Promise<string | null> {
  try {
    const top = (await git(dir, ["rev-parse", "--show-toplevel"])).trim();
    return top ? await userFs.realPath(top) : null;
  } catch {
    return null;
  }
}

async function worktreeTree(wt: string): Promise<{ wtHead: string; headTree: string; tree: string }> {
  const wtHead = (await git(wt, ["rev-parse", "HEAD"])).trim();
  const headTree = (await git(wt, ["rev-parse", "HEAD^{tree}"])).trim();
  const gitDir = (await git(wt, ["rev-parse", "--path-format=absolute", "--git-dir"])).trim();
  const index = path.join(gitDir, `ragon-auto-${process.pid}-${Date.now()}-${crypto.randomBytes(4).toString("hex")}.index`);
  const env = { GIT_INDEX_FILE: index };
  try {
    await git(wt, ["read-tree", "HEAD"], undefined, 60_000, env);
    await git(wt, ["add", "-A"], undefined, 60_000, env);
    const tree = (await git(wt, ["write-tree"], undefined, 60_000, env)).trim();
    return { wtHead, headTree, tree };
  } finally {
    await fsp.rm(index, { force: true });
  }
}

function nightTaskMeta(codexHome: string, record: LocalRunRecord): { repo: string | null; base: string | null; chosen: number | null } {
  if (!record.night_task_id || !ID_RE.test(record.night_task_id)) return { repo: null, base: null, chosen: null };
  const loaded = readNightTaskJson(codexHome, record.night_task_id, true);
  if (!loaded) return { repo: null, base: null, chosen: null };
  const { parsed } = loaded;
  const res = parsed.result && typeof parsed.result === "object" ? (parsed.result as Record<string, unknown>) : null;
  const best = res?.best_of && typeof res.best_of === "object" ? (res.best_of as Record<string, unknown>) : null;
  const chosen = best && typeof best.chosen === "number" && Number.isInteger(best.chosen) && best.chosen >= 1 ? best.chosen : null;
  return {
    repo: typeof parsed.repo === "string" && path.isAbsolute(parsed.repo) ? parsed.repo : null,
    base: typeof parsed.base === "string" && OBJECT_ID_RE.test(parsed.base) ? parsed.base : null,
    chosen,
  };
}

/** A branch Night Shift manages: `night/<name>` in `git check-ref-format` shape (matches the scheduler's check). */
function isNightBranch(s: string): boolean {
  if (!s.startsWith("night/") || s.length > 200 || s.endsWith(".") || s.includes("..") || s.includes("@{")) return false;
  // eslint-disable-next-line no-control-regex
  if (/[\x00-\x20\x7f~^:?*[\\]/.test(s)) return false;
  return s.slice(6).split("/").every((part) => part !== "" && !part.startsWith(".") && !part.endsWith(".lock"));
}

const OBJECT_ID_RE = /^[0-9a-f]{40,64}$/;

/** A Night task's recorded `branch` (`result.branch`), or null. */
function nightTaskBranch(codexHome: string, record: LocalRunRecord): string | null {
  if (!record.night_task_id || !ID_RE.test(record.night_task_id)) return null;
  try {
    const parsed = JSON.parse(fs.readFileSync(path.join(codexHome, "night", "tasks", `${record.night_task_id}.json`), "utf8")) as { result?: { branch?: unknown } };
    const branch = parsed.result?.branch;
    return typeof branch === "string" && isNightBranch(branch) ? branch : null;
  } catch {
    return null;
  }
}

/** The Night base commit only when it is a full hex id that really is a commit of `repo`. */
async function usableNightBase(repo: string, base: string | null): Promise<string | null> {
  if (!base || !OBJECT_ID_RE.test(base)) return null;
  return (await git(repo, ["cat-file", "-e", `${base}^{commit}`]).then(() => true, () => false)) ? base : null;
}

/**
 * One check for apply, discard and diff: the run record only names a worktree and a branch Ragon
 * created (`<codexHome>/session-worktrees/<run>` or `night/worktrees/<task>`; `automation/<id>/<run>`
 * or the Night task's own branch). Anything else is a 409 and nothing is touched. `linkedOnly` also
 * demands a registered linked (never main) worktree, for discard.
 */
async function validateRunPaths(codexHome: string, record: LocalRunRecord, linkedOnly: boolean): Promise<void> {
  const refuse = (what: string): never => {
    throw new ApiError(409, `not touched: the run's ${what} is not one Ragon created`);
  };
  if (typeof record.run_id !== "string" || !ID_RE.test(record.run_id)) return refuse("id");
  if (typeof record.automation_id !== "string" || !ID_RE.test(record.automation_id)) return refuse("automation id");
  if (record.worktree) {
    let sub: string;
    if (record.night_task_id) {
      if (!ID_RE.test(record.night_task_id)) return refuse("worktree");
      sub = path.join("night", "worktrees", record.night_task_id);
    } else {
      sub = path.join("session-worktrees", record.run_id);
    }
    const home = await userFs.realPath(codexHome).catch(() => codexHome);
    const expected = path.join(home, sub);
    const stat = await fsp.lstat(record.worktree).catch(() => null);
    if (stat) {
      if (stat.isSymbolicLink() || !stat.isDirectory()) return refuse("worktree");
      const real = await userFs.realPath(record.worktree).catch(() => null);
      if (real !== expected) return refuse("worktree");
      if (linkedOnly) {
        const out = await git(record.worktree, ["worktree", "list", "--porcelain", "-z"]).catch(() => "");
        const paths: string[] = [];
        for (const field of out.split("\0")) {
          if (field.startsWith("worktree ")) paths.push(await userFs.realPath(field.slice(9)).catch(() => field.slice(9)));
        }
        if (!paths.slice(1).includes(expected)) return refuse("worktree");
      }
    } else if (record.worktree !== expected) {
      return refuse("worktree");
    }
  }
  if (record.branch) {
    const ok = record.night_task_id
      ? isNightBranch(record.branch) && nightTaskBranch(codexHome, record) === record.branch
      : record.branch === `automation/${record.automation_id}/${record.run_id}`;
    if (!ok) refuse("branch");
  }
}

async function candidateRoots(codexHome: string, record: LocalRunRecord): Promise<string[]> {
  const roots: string[] = [];
  const addRoot = (candidate: string | null) => {
    if (candidate && !roots.includes(candidate)) roots.push(candidate);
  };
  if (record.worktree && (await userFs.isDirectory(record.worktree))) {
    addRoot(await mainWorktreeOf(record.worktree));
  }
  const night = nightTaskMeta(codexHome, record);
  if (night.repo && (await userFs.isDirectory(night.repo))) {
    addRoot(await gitTopLevel(night.repo));
  }
  const auto = loadAutomation(codexHome, record.automation_id);
  for (const cwd of auto?.file?.cwds ?? []) {
    if (cwd && (await userFs.isDirectory(cwd))) addRoot(await gitTopLevel(cwd));
  }
  return roots;
}

async function resolveTargetRoot(codexHome: string, record: LocalRunRecord, requestedCwd?: string | null): Promise<string> {
  const allowed = await candidateRoots(codexHome, record);
  if (requestedCwd && requestedCwd.trim()) {
    const asked = requestedCwd.trim();
    if (!path.isAbsolute(asked) || !(await userFs.isDirectory(asked))) {
      throw new ApiError(400, "cwd must be an existing absolute directory");
    }
    const top = await gitTopLevel(asked);
    if (!top) throw new ApiError(400, "cwd is not inside a Git work tree");
    if (!allowed.includes(top)) throw new ApiError(403, "cwd does not match a project of this run");
    return top;
  }
  if (allowed.length === 0) throw new ApiError(409, "could not locate the project repository for this run");
  if (allowed.length === 1) return allowed[0];
  if (record.worktree && (await userFs.isDirectory(record.worktree))) {
    const main = await mainWorktreeOf(record.worktree);
    if (main) return main;
  }
  throw new ApiError(400, "choose which project checkout to apply into");
}

async function localApplyRun(codexHome: string, record: LocalRunRecord, body: unknown): Promise<unknown> {
  if (record.state === "starting" || record.state === "running" || record.state === "needs_approval") {
    throw new ApiError(409, "the run is still in progress");
  }
  await validateRunPaths(codexHome, record, false);
  const reqCwd = body && typeof body === "object" && typeof (body as Record<string, unknown>).cwd === "string"
    ? ((body as Record<string, string>).cwd)
    : null;
  const wtExists = Boolean(record.worktree && (await userFs.isDirectory(record.worktree)));
  if (!wtExists && !record.branch) throw new ApiError(409, "the run has no worktree or branch to apply");
  const into = await resolveTargetRoot(codexHome, record, reqCwd);
  const nightBase = await usableNightBase(into, nightTaskMeta(codexHome, record).base);

  let patch = "";
  let label = record.branch || record.run_id;
  if (wtExists && record.worktree) {
    const { wtHead, tree } = await worktreeTree(record.worktree);
    const base = nightBase || (await git(into, ["merge-base", "HEAD", wtHead]).then((s) => s.trim(), () => wtHead));
    patch = await git(into, ["diff", "--binary", "--full-index", base, tree]);
  } else if (record.branch) {
    const branchRef = `refs/heads/${record.branch}`;
    await git(into, ["rev-parse", "--verify", "--quiet", branchRef]).catch(() => {
      throw new ApiError(409, `branch \`${record.branch}\` is not present in ${into}`);
    });
    const base = nightBase || (await git(into, ["merge-base", "HEAD", branchRef])).trim();
    patch = await git(into, ["diff", "--binary", "--full-index", base, branchRef]);
    label = record.branch;
  }

  if (!patch.trim()) {
    return { applied: false, message: `Nothing to apply: ${label} has no changes beyond ${into}.`, run: enrichLocalRun(codexHome, record) };
  }
  try {
    await git(into, ["apply", "--check", "--binary", "--whitespace=nowarn", "-"], patch);
  } catch (err) {
    throw new ApiError(409, `Not applied: the changes on ${label} conflict with ${into} (${(err as Error).message}). Nothing was changed.`);
  }
  await git(into, ["apply", "--binary", "--whitespace=nowarn", "-"], patch);
  return { applied: true, cwd: into, message: `Applied ${label} to ${into} as uncommitted changes.`, run: enrichLocalRun(codexHome, record) };
}

async function localDiscardRun(codexHome: string, record: LocalRunRecord): Promise<unknown> {
  if (record.state === "starting" || record.state === "running" || record.state === "needs_approval") {
    throw new ApiError(409, "the run is still in progress");
  }
  if (record.pinned) {
    throw new ApiError(409, "pinned runs keep their worktrees; unpin the run first");
  }
  await validateRunPaths(codexHome, record, true);
  const wtExists = Boolean(record.worktree && (await userFs.isDirectory(record.worktree)));
  if (!wtExists && !record.branch && !record.worktree) {
    return { discarded: false, snapshot: null, snapshot_ref: null, run: enrichLocalRun(codexHome, record) };
  }

  const roots = await candidateRoots(codexHome, record);
  const repoRoot = (wtExists && record.worktree ? await mainWorktreeOf(record.worktree) : null) ?? roots[0] ?? null;
  const snapshotRef = `${SNAPSHOTS}/${record.run_id}`;
  let snapshotSha: string | null = null;

  if (wtExists && record.worktree) {
    const { wtHead, headTree, tree } = await worktreeTree(record.worktree);
    if (tree !== headTree) {
      const commitEnv = {
        GIT_AUTHOR_NAME: "Ragon",
        GIT_AUTHOR_EMAIL: "ragon@localhost",
        GIT_COMMITTER_NAME: "Ragon",
        GIT_COMMITTER_EMAIL: "ragon@localhost",
      };
      const commit = (await git(record.worktree, ["commit-tree", tree, "-p", wtHead, "-m", `Ragon snapshot of ${record.run_id}`], undefined, 60_000, commitEnv)).trim();
      await git(record.worktree, ["update-ref", snapshotRef, commit]);
      snapshotSha = commit;
    } else if (record.branch) {
      await git(record.worktree, ["update-ref", snapshotRef, wtHead]);
      snapshotSha = wtHead;
    }
    if (!repoRoot) throw new ApiError(500, "not discarded: could not locate main repository to remove worktree");
    if (record.branch) {
      const tip = await git(repoRoot, ["rev-parse", "--verify", "--quiet", `refs/heads/${record.branch}`]).then((t) => t.trim(), () => "");
      if (tip && tip !== wtHead) {
        await git(repoRoot, ["update-ref", `${snapshotRef}-branch`, tip]);
        snapshotSha = snapshotSha ?? tip;
      }
    }
    try {
      await git(repoRoot, ["-c", "core.hooksPath=/dev/null", "worktree", "remove", "--force", record.worktree]);
    } catch {
      await git(repoRoot, ["-c", "core.hooksPath=/dev/null", "worktree", "remove", "--force", "--force", record.worktree]);
    }
  } else if (repoRoot && record.branch) {
    const branchRef = `refs/heads/${record.branch}`;
    const sha = await git(repoRoot, ["rev-parse", "--verify", "--quiet", branchRef]).then((s) => s.trim(), () => "");
    if (sha) {
      await git(repoRoot, ["update-ref", snapshotRef, sha]);
      snapshotSha = sha;
    }
  }

  if (repoRoot && record.branch) {
    await git(repoRoot, ["worktree", "prune"]).catch(() => {});
    const deleted = await git(repoRoot, ["branch", "-D", "--", record.branch]).then(() => true, () => false);
    const stillThere = await git(repoRoot, ["rev-parse", "--verify", "--quiet", `refs/heads/${record.branch}`]).then(() => true, () => false);
    if (!deleted && stillThere) {
      const kept = record.branch;
      record.worktree = null;
      await saveLocalRun(codexHome, record);
      throw new ApiError(500, `not discarded: could not delete branch \`${kept}\`; it is kept on the run`);
    }
  }

  record.worktree = null;
  record.branch = null;
  await saveLocalRun(codexHome, record);
  return {
    discarded: true,
    snapshot: snapshotSha,
    snapshot_ref: snapshotSha ? snapshotRef : null,
    run: enrichLocalRun(codexHome, record),
  };
}

async function localRunDiff(codexHome: string, runId: string, machine = "local"): Promise<unknown> {
  const record = findLocalRun(codexHome, runId, machine);
  if (!record) throw new ApiError(404, `not found: ${runId}`);
  await validateRunPaths(codexHome, record, false);
  const roots = await candidateRoots(codexHome, record);
  const repoRoot = roots[0] ?? null;
  const { base: rawNightBase, chosen: nightChosen } = nightTaskMeta(codexHome, record);
  const nightBase = repoRoot ? await usableNightBase(repoRoot, rawNightBase) : null;
  let diffText: string | null = null;

  if (record.worktree && (await userFs.isDirectory(record.worktree))) {
    try {
      const { wtHead, tree } = await worktreeTree(record.worktree);
      const dir = repoRoot ?? record.worktree;
      const base = nightBase || (repoRoot ? await git(repoRoot, ["merge-base", "HEAD", wtHead]).then((s) => s.trim(), () => wtHead) : wtHead);
      diffText = await git(dir, ["diff", "--no-color", base, tree]);
    } catch {
      diffText = null;
    }
  }
  if (!diffText && repoRoot && record.branch) {
    const branchRef = `refs/heads/${record.branch}`;
    const hasBranch = await git(repoRoot, ["rev-parse", "--verify", "--quiet", branchRef]).then(() => true, () => false);
    if (hasBranch) {
      const base = nightBase || (await git(repoRoot, ["merge-base", "HEAD", branchRef]).then((s) => s.trim(), () => ""));
      if (base) diffText = await git(repoRoot, ["diff", "--no-color", `${base}..${branchRef}`]).catch(() => null);
    }
  }
  if (!diffText && repoRoot) {
    const snapRef = `${SNAPSHOTS}/${record.run_id}`;
    const hasSnap = await git(repoRoot, ["rev-parse", "--verify", "--quiet", snapRef]).then(() => true, () => false);
    if (hasSnap) {
      const hasBase = nightBase ? await git(repoRoot, ["cat-file", "-e", `${nightBase}^{commit}`]).then(() => true, () => false) : false;
      const spec = hasBase && nightBase ? `${nightBase}..${snapRef}` : `${snapRef}^..${snapRef}`;
      diffText = await git(repoRoot, ["diff", "--no-color", spec]).catch(() => null);
    }
  }
  if (!diffText && record.night_task_id && ID_RE.test(record.night_task_id)) {
    const night = path.join(codexHome, "night");
    for (const logsDir of [path.join(night, "logs"), path.join(night, "archive", "logs")]) {
      const candidates = nightChosen
        ? [path.join(logsDir, `${record.night_task_id}-a${nightChosen}.diff`), path.join(logsDir, `${record.night_task_id}.diff`)]
        : [path.join(logsDir, `${record.night_task_id}.diff`)];
      for (const candidate of candidates) {
        try {
          diffText = fs.readFileSync(candidate, "utf8");
          break;
        } catch {
          diffText = null;
        }
      }
      if (diffText) break;
    }
  }
  if (diffText && diffText.length > DIFF_LIMIT) {
    diffText = `${diffText.slice(0, DIFF_LIMIT)}\n[cut at 512 KB]`;
  }
  return {
    run_id: record.run_id,
    branch: record.branch ?? null,
    diff_stat: record.diff_stat ?? null,
    diff: diffText?.trim() ? diffText : null,
  };
}

function firstLine(text?: string | null): string | null {
  if (!text) return null;
  for (const line of text.split(/\r?\n/)) {
    if (line.trim()) return line.trim();
  }
  return null;
}

function reportSummary(record: LocalRunRecord): string {
  if (record.state === "needs_approval") {
    return firstLine(record.error) ?? firstLine(record.final_message) ?? "Needs approval in Ragon";
  }
  if (record.state === "skipped") {
    return firstLine(record.error) ?? (firstLine(record.skip_reason) ? `Skipped: ${firstLine(record.skip_reason)}` : "Skipped");
  }
  if (record.state === "failed") {
    const err = firstLine(record.error);
    if (err) return err.toLowerCase().startsWith("failed") ? err : `Failed: ${err}`;
    return firstLine(record.final_message) ?? "Failed";
  }
  if (record.state === "timed_out") return firstLine(record.error) ?? "Timed out";
  const msg = firstLine(record.final_message);
  if (msg && msg !== NO_FINDINGS_SENTINEL) return msg;
  return firstLine(record.diff_stat) ?? "Completed with no findings";
}

// What a bridge gets of a run (AU-2): the state and counts, never file contents, a message or an error text.
function bridgeSummary(record: LocalRunRecord): string {
  const labels: Record<string, string> = {
    done: "Done",
    failed: "Failed",
    timed_out: "Timed out",
    needs_approval: "Needs approval in Ragon",
  };
  const parts = [labels[record.state] ?? "Skipped"];
  const statLine = (record.diff_stat ?? "").split("\n").reverse().find((line) => line.includes("changed"));
  const files = statLine ? Number.parseInt(statLine.trim().split(/\s+/)[0] ?? "", 10) : Number.NaN;
  if (Number.isInteger(files)) parts.push(`${files} file${files === 1 ? "" : "s"} changed`);
  if (record.findings) parts.push("findings");
  return parts.join(", ");
}

function formatReportText(displayName: string, project: string, summary: string, link: string): string {
  const header = project ? `**${displayName}** (${project})` : `**${displayName}**`;
  const body = `${header}\n${summary}`;
  const footer = `\n${link}`;
  if ([...body].length + [...footer].length <= REPORT_CHARS) return `${body}${footer}`;
  const keep = Math.max(0, REPORT_CHARS - [...footer].length - 1);
  return `${[...body].slice(0, keep).join("")}\u2026${footer}`;
}

function localReports(codexHome: string, machine: string, afterMs: number, airgapped: boolean, desktop: boolean) {
  if (airgapped) return { reports: [], latest: afterMs, airgapped: true };
  const runs = listPersistedLocalRuns(codexHome)
    .filter((rec) => stampOfRun(rec) > afterMs)
    .sort((a, b) => stampOfRun(a) - stampOfRun(b) || a.run_id.localeCompare(b.run_id));
  const automations = new Map(listLocalAutomations(codexHome).map((a) => [a.id, a]));
  let latest = afterMs;
  const reports: Record<string, unknown>[] = [];
  for (const record of runs) {
    if (!["done", "failed", "timed_out", "needs_approval", "skipped"].includes(record.state)) continue;
    if (record.automation_id === "night-shift" || Boolean(record.night_task_id)) continue;
    const auto = automations.get(record.automation_id);
    if (!auto) continue;
    if (auto.sidecar.kind === "night") continue;
    if ((auto.sidecar.node && auto.sidecar.node !== machine) || (record.machine && record.machine !== machine)) continue;
    // A run the bridge switch filters out still advances the watermark (as in the Rust scheduler), so
    // switching it on later does not release the results of the period it was off.
    const bridgeOk = desktop || auto.sidecar.bridge === true;
    const notify = auto.sidecar.notify ?? "findings";
    const wanted = !bridgeOk || notify === "never"
      ? false
      : notify === "always"
        ? record.state !== "skipped" || !record.archived
        : Boolean(record.findings) || (record.state === "skipped" && !record.archived) || record.state === "needs_approval";
    const stamp = stampOfRun(record);
    if (stamp > latest) latest = stamp;
    if (wanted) {
      const displayName = auto.file?.name?.trim() || record.automation_id;
      const project = (auto.file?.cwds ?? []).filter(Boolean).map((c) => path.basename(c)).join(", ");
      const summary = desktop ? reportSummary(record) : bridgeSummary(record);
      const link = `ragon://automations/${record.run_id}`;
      reports.push({
        run_id: record.run_id,
        automation_id: record.automation_id,
        name: auto.file?.name ?? null,
        state: record.state,
        findings: record.findings,
        ...(desktop
          ? { final_message: record.final_message ?? null, error: record.error ?? null, skip_reason: record.skip_reason ?? null }
          : {}),
        ended_at_ms: record.ended_at_ms ?? null,
        project,
        summary,
        link,
        text: formatReportText(displayName, project, summary, link),
        stamp_ms: stamp,
      });
    }
  }
  return { reports, latest };
}

function findRunnerExecutable(home: string, ragonPath: string | null, env: NodeJS.ProcessEnv): string | null {
  const override = env.RAGON_AUTOMATION_RUNNER?.trim();
  if (override && fs.existsSync(override)) return override;
  const exe = process.platform === "win32" ? "ragon-automation-run-one.exe" : "ragon-automation-run-one";
  if (ragonPath) {
    try {
      const beside = path.join(path.dirname(fs.realpathSync(ragonPath)), exe);
      if (fs.existsSync(beside)) return beside;
    } catch {
      // Fall through to standard install dir.
    }
  }
  const installed = path.join(home, ".local", "share", "dreamference", "ragon", "bin", exe);
  return fs.existsSync(installed) ? installed : null;
}

async function handleLocalRequest(options: {
  codexHome: string;
  home: string;
  ragonPath: string | null;
  airgapped: boolean;
  req: AutomationRequest;
  env: NodeJS.ProcessEnv;
}): Promise<unknown> {
  const { codexHome, home, ragonPath, airgapped, req, env } = options;
  const parsedUrl = new URL(req.path, "http://127.0.0.1");
  const rest = parsedUrl.pathname.slice(ROUTE.length);
  const segments = rest.split("/").filter(Boolean).map(decodeURIComponent);
  const machine = machineName(home, env);
  const nowMs = Date.now();

  if (req.method === "GET" && (segments.length === 0 || (segments.length === 1 && segments[0] === "index"))) {
    const nextDue = loadSchedulerNextDue(codexHome);
    return {
      machine,
      automations: listLocalAutomations(codexHome).map((item) => toAutomationView(item, machine, nextDue)),
    };
  }
  if (req.method === "GET" && segments.length === 1 && segments[0] === "runs") {
    const afterRaw = parsedUrl.searchParams.get("after");
    const after = afterRaw !== null && /^-?\d+$/.test(afterRaw) ? Number(afterRaw) : null;
    let runs = listLocalRuns(codexHome, after, machine);
    if (parsedUrl.searchParams.get("archived") === "false") runs = runs.filter((r) => !r.archived);
    const latest = runs.length > 0 ? Math.max(...runs.map(stampOfRun)) : after;
    return { runs: runs.map((r) => enrichLocalRun(codexHome, r)), latest };
  }
  if (req.method === "GET" && segments.length === 3 && segments[0] === "runs" && segments[2] === "diff") {
    return localRunDiff(codexHome, segments[1], machine);
  }
  if (req.method === "GET" && segments.length === 1 && segments[0] === "reports") {
    const afterRaw = parsedUrl.searchParams.get("after");
    const after = afterRaw !== null && /^-?\d+$/.test(afterRaw) ? Number(afterRaw) : 0;
    return localReports(codexHome, machine, after, airgapped, parsedUrl.searchParams.get("desktop") === "1");
  }
  if (req.method === "POST" && segments.length === 3 && segments[0] === "runs") {
    const [, runId, action] = segments;
    const record = findLocalRun(codexHome, runId, machine);
    if (!record) throw new ApiError(404, `not found: ${runId}`);
    if (record.machine && record.machine !== machine) throw new ApiError(409, `owned by ${record.machine}`);
    const auto = loadAutomation(codexHome, record.automation_id);
    if (auto?.sidecar.node && auto.sidecar.node !== machine) throw new ApiError(409, `owned by ${auto.sidecar.node}`);
    if (action === "apply") return localApplyRun(codexHome, record, req.body);
    if (action === "discard") return localDiscardRun(codexHome, record);
    if (action !== "read" && action !== "archive" && action !== "pin") throw new ApiError(404, "no such run action");
    const val = req.body && typeof req.body === "object" && typeof (req.body as Record<string, unknown>).value === "boolean"
      ? ((req.body as Record<string, boolean>).value)
      : true;
    if (action === "read") record.read = val;
    else if (action === "archive") record.archived = val;
    else record.pinned = val;
    await saveLocalRun(codexHome, record);
    return { run: enrichLocalRun(codexHome, record) };
  }
  if (req.method === "POST" && segments.length === 0) {
    if (!req.body || typeof req.body !== "object") throw new ApiError(400, "send an automation as JSON");
    const payload = req.body as Record<string, unknown>;
    const name = typeof payload.name === "string" ? payload.name.trim() : "";
    const prompt = typeof payload.prompt === "string" ? payload.prompt : "";
    const kind = payload.kind === "heartbeat" ? "heartbeat" : payload.kind === "cron" || payload.kind === undefined ? "cron" : null;
    const status = payload.status === "PAUSED" ? "PAUSED" : payload.status === "ACTIVE" || payload.status === undefined ? "ACTIVE" : null;
    const rrule = typeof payload.rrule === "string" ? payload.rrule.trim() : "";
    const cwds = Array.isArray(payload.cwds) && payload.cwds.every((c) => typeof c === "string") ? (payload.cwds as string[]) : [];
    if (!kind) throw new ApiError(400, "kind must be cron or heartbeat");
    if (!status) throw new ApiError(400, "status must be ACTIVE or PAUSED");
    if (!name) throw new ApiError(400, "name must not be empty");
    if (!prompt.trim()) throw new ApiError(400, "prompt must not be empty");
    if (kind === "cron" && [...prompt].length > MAX_STANDALONE_PROMPT_CHARS) {
      throw new ApiError(400, `the prompt is longer than ${MAX_STANDALONE_PROMPT_CHARS} characters`);
    }
    if (cwds.length > MAX_PROJECTS_PER_AUTOMATION) {
      throw new ApiError(400, `at most ${MAX_PROJECTS_PER_AUTOMATION} projects per automation`);
    }
    validateRruleSyntax(rrule);
    const id = typeof payload.id === "string" && payload.id ? payload.id : makeSlugId(name);
    if (id === "runs" || id === "reports" || id === "placed") throw new ApiError(400, "that id is a route name");
    validateId(id);
    if (loadAutomation(codexHome, id)) throw new ApiError(400, `automation \`${id}\` already exists`);
    if (kind === "heartbeat") {
      if (typeof payload.target_thread_id !== "string" || !payload.target_thread_id.trim()) {
        throw new ApiError(400, "heartbeat requires target_thread_id");
      }
      validateHeartbeatEnvelope(id, prompt);
    }
    const sidecarIn = payload.sidecar && typeof payload.sidecar === "object" ? (payload.sidecar as SidecarModel) : {};
    const sidecar: SidecarModel = { ...sidecarIn, node: sidecarIn.node || machine };
    if (sidecar.node !== machine) throw new ApiError(409, "foreign create requires a reachable primary ragon web");
    validateSidecar(sidecar);
    // AU-1: the creation question has no default. Without a primary this computer cannot place a node run.
    if (sidecar.placed_from !== undefined) throw new ApiError(400, "placed_from is set by the node that takes a placed run");
    if (sidecar.kind !== "night") {
      if (sidecar.placement === undefined) {
        throw new ApiError(400, "placement is required: choose node (placed by the primary) or computer (this computer, while awake)");
      }
      if (sidecar.placement === "node") throw new ApiError(409, "node placement needs a reachable primary ragon web");
    }

    if (status === "ACTIVE") {
      const existingActive = listLocalAutomations(codexHome).filter(
        (a) => (a.sidecar.node || machine) === machine && a.file && !a.validation_error && a.file.status === "ACTIVE" && a.file.kind === kind,
      ).length;
      const limit = kind === "heartbeat" ? MAX_ACTIVE_HEARTBEATS : MAX_ACTIVE_STANDALONE;
      if (existingActive >= limit) throw new ApiError(409, `${limit} active ${kind} automations on this machine is the limit`);
    }

    const extra: Record<string, unknown> = payload.extra && typeof payload.extra === "object"
      ? { ...(payload.extra as Record<string, unknown>) }
      : {};
    if (!("execution_environment" in extra) && sidecar.run_in) {
      extra.execution_environment = sidecar.run_in;
    }
    const file: AutomationFileModel = {
      version: 1,
      id,
      kind,
      name,
      prompt,
      status,
      rrule,
      cwds,
      ...(typeof payload.model === "string" && payload.model ? { model: payload.model } : {}),
      ...(typeof payload.reasoning_effort === "string" && payload.reasoning_effort ? { reasoning_effort: payload.reasoning_effort } : {}),
      ...(typeof payload.target_thread_id === "string" && payload.target_thread_id ? { target_thread_id: payload.target_thread_id } : {}),
      ...(typeof payload.destination === "string" && payload.destination ? { destination: payload.destination } : {}),
      created_at: nowMs,
      updated_at: nowMs,
      extra,
    };
    await writePrivateFile(path.join(codexHome, "automations", id, "automation.toml"), serializeAutomationToml(file, null));
    await writePrivateFile(path.join(codexHome, "ragon-automations", id, "ragon.toml"), `${stringifyToml(sidecar as Record<string, unknown>).trimEnd()}\n`);
    const created = loadAutomation(codexHome, id)!;
    return { automation: toAutomationView(created, machine, loadSchedulerNextDue(codexHome)) };
  }
  if (req.method === "PATCH" && segments.length === 1) {
    const id = segments[0];
    validateId(id);
    const current = loadAutomation(codexHome, id);
    if (!current) throw new ApiError(404, `not found: ${id}`);
    const owner = current.sidecar.node || machine;
    if (owner !== machine) throw new ApiError(409, `owned by ${owner}`);
    if (!current.file) throw new ApiError(409, "the automation file is invalid; fix the file first");
    if (!req.body || typeof req.body !== "object") throw new ApiError(400, "send a patch as JSON");
    const patch = req.body as Record<string, unknown>;

    const nextKind = patch.kind === "cron" || patch.kind === "heartbeat" ? patch.kind : current.file.kind;
    const nextName = typeof patch.name === "string" ? patch.name.trim() : current.file.name;
    const nextPrompt = typeof patch.prompt === "string" ? patch.prompt : current.file.prompt;
    const nextStatus = patch.status === "ACTIVE" || patch.status === "PAUSED" ? patch.status : current.file.status;
    const nextRrule = typeof patch.rrule === "string" ? patch.rrule.trim() : current.file.rrule;
    const nextCwds = Array.isArray(patch.cwds) && patch.cwds.every((c) => typeof c === "string") ? (patch.cwds as string[]) : current.file.cwds;
    if (!nextName) throw new ApiError(400, "name must not be empty");
    if (!nextPrompt.trim()) throw new ApiError(400, "prompt must not be empty");
    if (nextKind === "cron" && [...nextPrompt].length > MAX_STANDALONE_PROMPT_CHARS) {
      throw new ApiError(400, `the prompt is longer than ${MAX_STANDALONE_PROMPT_CHARS} characters`);
    }
    if (nextCwds.length > MAX_PROJECTS_PER_AUTOMATION) {
      throw new ApiError(400, `at most ${MAX_PROJECTS_PER_AUTOMATION} projects per automation`);
    }
    validateRruleSyntax(nextRrule);
    if (nextKind === "heartbeat") validateHeartbeatEnvelope(id, nextPrompt);

    let nextSidecar = current.sidecar;
    if (patch.sidecar && typeof patch.sidecar === "object") {
      nextSidecar = { ...current.sidecar, ...(patch.sidecar as SidecarModel) };
      if (nextSidecar.placement !== current.sidecar.placement || nextSidecar.placed_from !== current.sidecar.placed_from) {
        throw new ApiError(400, "placement cannot be changed after creation; create a new automation");
      }
      if (nextSidecar.node && nextSidecar.node !== machine) throw new ApiError(409, `owned by ${nextSidecar.node}`);
      validateSidecar(nextSidecar);
    }

    const activating = nextStatus === "ACTIVE" && current.file.status !== "ACTIVE";
    if (activating || (nextKind !== current.file.kind && nextStatus === "ACTIVE")) {
      const existingActive = listLocalAutomations(codexHome).filter(
        (a) => a.id !== id && (a.sidecar.node || machine) === machine && a.file && !a.validation_error && a.file.status === "ACTIVE" && a.file.kind === nextKind,
      ).length;
      const limit = nextKind === "heartbeat" ? MAX_ACTIVE_HEARTBEATS : MAX_ACTIVE_STANDALONE;
      if (existingActive >= limit) throw new ApiError(409, `${limit} active ${nextKind} automations on this machine is the limit`);
    }

    const resolveOpt = (key: string, prev?: string): string | undefined => {
      if (!(key in patch)) return prev;
      const val = patch[key];
      return typeof val === "string" && val ? val : undefined;
    };
    const nextExtra = { ...current.file.extra };
    if (patch.extra && typeof patch.extra === "object") Object.assign(nextExtra, patch.extra as Record<string, unknown>);
    if (nextSidecar.run_in) nextExtra.execution_environment = nextSidecar.run_in;

    const updatedFile: AutomationFileModel = {
      ...current.file,
      kind: nextKind,
      name: nextName,
      prompt: nextPrompt,
      status: nextStatus,
      rrule: nextRrule,
      cwds: nextCwds,
      model: resolveOpt("model", current.file.model),
      reasoning_effort: resolveOpt("reasoning_effort", current.file.reasoning_effort),
      target_thread_id: resolveOpt("target_thread_id", current.file.target_thread_id),
      destination: resolveOpt("destination", current.file.destination),
      updated_at: nowMs,
      extra: nextExtra,
    };
    await writePrivateFile(path.join(codexHome, "automations", id, "automation.toml"), serializeAutomationToml(updatedFile, current.rawToml));
    if (patch.sidecar) {
      await writePrivateFile(path.join(codexHome, "ragon-automations", id, "ragon.toml"), `${stringifyToml(nextSidecar as Record<string, unknown>).trimEnd()}\n`);
    }
    const reloaded = loadAutomation(codexHome, id)!;
    return { automation: toAutomationView(reloaded, machine, loadSchedulerNextDue(codexHome)) };
  }
  if (req.method === "DELETE" && segments.length === 1) {
    const id = segments[0];
    validateId(id);
    const current = loadAutomation(codexHome, id);
    if (!current) throw new ApiError(404, `not found: ${id}`);
    const owner = current.sidecar.node || machine;
    if (owner !== machine) throw new ApiError(409, `owned by ${owner}`);
    const trashRoot = path.join(codexHome, "automations-trash", `${nowMs}-${id}`);
    await fsp.mkdir(trashRoot, { recursive: true, mode: 0o700 });
    const autoDir = path.join(codexHome, "automations", id);
    const sideDir = path.join(codexHome, "ragon-automations", id);
    if (await userFs.isDirectory(autoDir)) await fsp.rename(autoDir, path.join(trashRoot, "automation"));
    if (await userFs.isDirectory(sideDir)) await fsp.rename(sideDir, path.join(trashRoot, "sidecar"));
    return { deleted: id };
  }
  if (req.method === "POST" && segments.length === 2 && segments[1] === "run") {
    const id = segments[0];
    validateId(id);
    const current = loadAutomation(codexHome, id);
    if (!current) throw new ApiError(404, `not found: ${id}`);
    const owner = current.sidecar.node || machine;
    if (owner !== machine) throw new ApiError(409, `owned by ${owner}`);
    if (!current.file || current.validation_error) {
      throw new ApiError(409, "the automation file is invalid; fix the file first");
    }
    const runner = findRunnerExecutable(home, ragonPath, env);
    if (!runner) {
      throw new ApiError(503, "neither ragon web nor the automation runner is available on this machine");
    }
    const runId = makeRunId(nowMs);
    const cwd = current.file.cwds[0] || home;
    const child = spawn(
      runner,
      ["--automation", id, "--run-id", runId, "--scheduled-at-ms", String(nowMs), "--cwd", cwd],
      { detached: true, stdio: "ignore", env: { ...env, CODEX_HOME: codexHome } },
    );
    child.on("error", () => {});
    child.unref();
    return { accepted: true, run_id: runId };
  }

  throw new ApiError(404, "no such automations route");
}

/**
 * Handles one `/api/automations*` request for the desktop app: through `ragon web` when it is
 * reachable, otherwise against the local store under `codexHome`.
 */
export async function handleAutomationsRequest(options: {
  codexHome: string | null;
  home: string;
  ragonPath?: string | null;
  airgapped?: boolean;
  request: AutomationRequest;
  env?: NodeJS.ProcessEnv;
  /** Replaces the HTTP call to `ragon web` (tests inject a stand-in so nothing is contacted). */
  webTransport?: AutomationsWebTransport;
}): Promise<unknown> {
  const { codexHome, home, request } = options;
  const env = options.env ?? process.env;
  if (!codexHome) throw new Error("there is no CODEX_HOME");
  if (!["GET", "POST", "PATCH", "DELETE"].includes(request.method)) {
    throw new Error("unsupported automations method");
  }
  if (
    typeof request.path !== "string" ||
    !(request.path === ROUTE || request.path.startsWith(`${ROUTE}/`) || request.path.startsWith(`${ROUTE}?`)) ||
    request.path.includes("\\") ||
    /[\u0000-\u001f\u007f]/.test(request.path)
  ) {
    throw new Error("not an automations route");
  }
  const parsed = new URL(request.path, "http://127.0.0.1");
  const segments = parsed.pathname.split("/").filter(Boolean);
  if (segments.some((seg) => seg === "." || seg === "..")) {
    throw new Error("invalid automations route");
  }

  const web = await (options.webTransport ?? tryWebRequest)(codexHome, request, env);
  if (web.handled) {
    if (web.status >= 200 && web.status < 300) return web.body;
    const msg = web.body && typeof web.body === "object" && typeof (web.body as Record<string, unknown>).error === "string"
      ? ((web.body as Record<string, string>).error)
      : `automations request failed (HTTP ${web.status})`;
    throw new Error(msg);
  }

  try {
    return await handleLocalRequest({
      codexHome,
      home,
      ragonPath: options.ragonPath ?? null,
      airgapped: Boolean(options.airgapped),
      req: request,
      env,
    });
  } catch (err) {
    if (err instanceof ApiError || err instanceof GitError) throw new Error(err.message);
    throw err;
  }
}

/**
 * Polls `/api/automations/reports?after=` while the desktop app is open and emits OS notifications
 * for new findings (§4.7). Suppressed completely when `/airgapped` is `on`.
 */
export class AutomationReportPoller {
  private afterMs: number | null = null;


  constructor(
    private readonly deps: {
      codexHome: () => string | null;
      home: string;
      airgappedOn: () => Promise<boolean>;
      onNotify: (notice: AutomationNotification) => void;
      env?: NodeJS.ProcessEnv;
      webTransport?: AutomationsWebTransport;
      now?: () => number;
    },
  ) {}

  async tick(): Promise<void> {
    const codexHome = this.deps.codexHome();
    if (!codexHome) return;
    const now = this.deps.now ? this.deps.now() : Date.now();
    const airgapped = await this.deps.airgappedOn().catch(() => true);
    if (airgapped) {
      // Never notify at /airgapped on (§4.7); advance watermark so silent runs do not burst later.
      if (this.afterMs === null || now > this.afterMs) this.afterMs = now;
      return;
    }

    const initial = this.afterMs === null;
    const queryAfter = this.afterMs ?? 0;
    let response: { reports?: Record<string, unknown>[]; latest?: number; airgapped?: boolean };
    try {
      response = (await handleAutomationsRequest({
        codexHome,
        home: this.deps.home,
        airgapped: false,
        request: { method: "GET", path: `${ROUTE}/reports?after=${queryAfter}&desktop=1` },
        env: this.deps.env,
        webTransport: this.deps.webTransport ?? ((root, req, env) => tryWebRequest(root, req, env, true)),
      })) as typeof response;
    } catch {
      if (initial) this.afterMs = now;
      return;
    }

    const latest = response?.latest;
    if (typeof latest !== "number" || !Number.isSafeInteger(latest) || latest < queryAfter) return;
    if (response.airgapped === true) {
      this.afterMs = Math.max(this.afterMs ?? 0, latest, now);
      return;
    }
    const reports = response.reports;
    if (!Array.isArray(reports) || reports.length > 1024) return;
    if (initial) {
      this.afterMs = Math.max(this.afterMs ?? 0, latest, now);
      return;
    }

    // Only this bounded batch needs deduplication. Replayed records fall behind the cursor.
    const seen = new Set<string>();
    const floor = Math.max(queryAfter, this.afterMs ?? 0);
    this.afterMs = Math.max(floor, latest);
    for (const item of reports) {
      const stamp = item?.stamp_ms;
      if (typeof stamp !== "number" || !Number.isSafeInteger(stamp) || stamp <= floor || stamp > latest) continue;
      const runId = typeof item.run_id === "string" ? item.run_id : "";
      if (!runId || seen.has(runId)) continue;
      seen.add(runId);
      const automationId = typeof item.automation_id === "string" ? item.automation_id : "automation";
      const name = typeof item.name === "string" && item.name.trim() ? item.name.trim() : automationId;
      const project = typeof item.project === "string" && item.project.trim() ? ` (${item.project.trim()})` : "";
      const summary = typeof item.summary === "string" && item.summary.trim() ? item.summary.trim() : "New automation finding";
      const link = typeof item.link === "string" && item.link.startsWith("ragon://automations/")
        ? item.link
        : `ragon://automations/${runId}`;
      this.deps.onNotify({
        runId,
        automationId,
        title: `${name}${project}`,
        body: summary,
        link,
      });
    }
  }
}

// Unused constant export check helper for documentation parity.
export { DEFAULT_CATCH_UP_HOURS, DEFAULT_MAX_MINUTES };
