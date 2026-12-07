// Scheduled automations in the desktop app (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §§3, 4.1,
// 4.6, 4.7): forwards `/api/automations*` to `ragon web` on loopback (or `RAGON_AUTOMATIONS_API_URL`)
// using the same loopback one-time login code or device cookie as `ragon automations` (`remote.rs`),
// and falls back to the local store under `$CODEX_HOME/{automations,ragon-automations}` when
// `ragon web` is not running (e.g. a client machine running `ragon-automations-serve`). Also counts
// unread inbox items for the tray and polls reports for OS notifications when the app is open
// (silent at `/airgapped on`, §4.7). No Electron import here, so it tests standalone.

import { spawn, spawnSync } from "node:child_process";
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
  const err = idError(id);
  if (err) throw new ApiError(400, err);
}

/** Throws a 400 for the first RRULE problem; `validateRrule` below holds the rules. */
export function validateRruleSyntax(raw: string): void {
  const err = validateRrule(raw);
  if (err) throw new ApiError(400, err);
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
  await fsp.writeFile(tmp, content, { encoding: "utf8", mode: 0o600 });
  try {
    await fsp.rename(tmp, filePath);
  } catch (err) {
    await fsp.rm(tmp, { force: true });
    throw err;
  }
}

function readCredentialFromDisk(codexHome: string, env: NodeJS.ProcessEnv): { cookie: string; sessionOnly: boolean } | null {
  const rawEnv = env.RAGON_AUTOMATIONS_COOKIE?.trim();
  const raw = rawEnv || (() => {
    try {
      return fs.readFileSync(path.join(codexHome, "web", "device-cookie"), "utf8").trim();
    } catch {
      return "";
    }
  })();
  if (!raw || raw.includes(";") || /\s/.test(raw)) return null;
  if (raw.startsWith("ragon_device=")) return { cookie: raw, sessionOnly: false };
  if (raw.startsWith("ragon_session=")) return { cookie: raw, sessionOnly: true };
  if (!rawEnv && !raw.includes("=")) return { cookie: `ragon_device=${raw}`, sessionOnly: false };
  return null;
}

async function issueLoopbackLoginCode(webStateDir: string): Promise<{ code: string; file: string }> {
  const code = crypto.randomBytes(16).toString("hex");
  const hash = crypto.createHash("sha256").update(code, "utf8").digest("hex");
  const loginsDir = path.join(webStateDir, "logins");
  await fsp.mkdir(loginsDir, { recursive: true, mode: 0o700 });
  const expires = Math.floor(Date.now() / 1000) + LOGIN_CODE_LIFETIME_SECS;
  const file = path.join(loginsDir, hash);
  await writePrivateFile(file, JSON.stringify({ expires }));
  return { code, file };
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

/** The port `ragon web` wrote to `<CODEX_HOME>/web/server.json`, or the default port while it is absent. */
function runningWebPort(codexHome: string): number {
  try {
    const raw = JSON.parse(fs.readFileSync(path.join(codexHome, "web", "server.json"), "utf8")) as Record<string, unknown>;
    const port = Number(raw.port);
    if (Number.isInteger(port) && port >= 1 && port <= 65535) return port;
  } catch {
    // Default port when server.json is absent.
  }
  return 3100;
}

let cachedSessionCookie: { home: string; authority: string; cookie: string } | null = null;

async function tryWebRequest(
  codexHome: string,
  req: AutomationRequest,
  env: NodeJS.ProcessEnv,
): Promise<{ handled: false } | { handled: true; status: number; body: unknown }> {
  const explicitUrl = env.RAGON_AUTOMATIONS_API_URL?.trim();
  const port = Number(env.RAGON_WEB_PORT) || runningWebPort(codexHome);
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

  const diskCred = readCredentialFromDisk(codexHome, env);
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
    const login = await issueLoopbackLoginCode(webState);
    let loginReply: RawHttpReply;
    try {
      loginReply = await rawHttpRequest({
        ip: resolvedIp,
        port: targetPort,
        authority,
        method: "GET",
        path: `/login?code=${login.code}`,
      });
    } catch (err) {
      // A stopped `ragon web` never redeems the code: do not leave it behind.
      await fsp.rm(login.file, { force: true });
      throw err;
    }
    if (loginReply.status !== 303) {
      await fsp.rm(login.file, { force: true });
      return null;
    }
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
      // 503 = `ragon web` is up but has no scheduler handler installed: the local store answers.
      if (reply.status === 503 && !explicitUrl) return { handled: false };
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

// -- Local store (hardened: store lock, atomic writes, format-preserving patch) -----------------

const MAX_ID_LEN = 128;
const MAX_SLUG_LEN = 121;
const HEARTBEAT_SAMPLE_TIME_ISO = "2026-12-31T23:59:59.999999999+00:00";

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

function stringList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((v): v is string => typeof v === "string") : [];
}

function idError(id: string): string | null {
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
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
}

function atomicWrite(target: string, text: string): void {
  privateDir(path.dirname(target));
  const tmp = `${target}.tmp-${process.pid}-${crypto.randomBytes(4).toString("hex")}`;
  fs.writeFileSync(tmp, text, { encoding: "utf8", mode: 0o600 });
  fs.renameSync(tmp, target);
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
  const sidecars = path.join(codexHome, "ragon-automations");
  privateDir(sidecars);
  const lockPath = path.join(sidecars, ".lock");
  return fs.openSync(lockPath, fs.constants.O_CREAT | fs.constants.O_RDWR, 0o600);
}

function withStoreLock<T>(codexHome: string, alreadyLocked: boolean, fn: () => T): T {
  if (alreadyLocked) return fn();
  const fd = openStoreLockFd(codexHome);
  try {
    if (process.platform !== "win32") {
      let locked = false;
      for (const [cmd, args] of posixLockCommands()) {
        const res = spawnSync(cmd, args, {
          stdio: ["ignore", "ignore", "ignore", fd],
        });
        if (res.error) {
          const code = (res.error as NodeJS.ErrnoException).code;
          if (code === "ENOENT" || code === "EACCES") continue;
          throw new ApiError(503, "automations store lock failed");
        }
        if (res.status === 0) {
          locked = true;
          break;
        }
        if ((cmd === "flock" && res.status === 1) || res.status === 75) {
          throw new ApiError(503, "automations store lock timed out");
        }
      }
      if (!locked) {
        throw new ApiError(503, "automations store lock unavailable");
      }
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
    if (process.platform !== "win32") {
      let locked = false;
      for (const [cmd, args] of posixLockCommands()) {
        const outcome = await runLockCommandAsync(cmd, args, fd);
        if (outcome === "locked") {
          locked = true;
          break;
        }
        if (outcome === "timed_out") {
          throw new ApiError(503, "automations store lock timed out");
        }
        if (outcome === "failed") {
          throw new ApiError(503, "automations store lock failed");
        }
      }
      if (!locked) {
        throw new ApiError(503, "automations store lock unavailable");
      }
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
  if (cwds.length > MAX_PROJECTS_PER_AUTOMATION) return { file: null, error: `validation error: at most ${MAX_PROJECTS_PER_AUTOMATION} projects per automation` };
  if (cwds.some((c) => !c.trim())) return { file: null, error: "validation error: cwds must not contain empty paths" };
  if (kind === "cron" && Array.from(prompt).length > MAX_STANDALONE_PROMPT_CHARS) {
    return { file: null, error: `validation error: standalone prompt exceeds ${MAX_STANDALONE_PROMPT_CHARS} characters` };
  }
  if (kind === "heartbeat") {
    if (typeof doc.target_thread_id !== "string" || !doc.target_thread_id.trim()) {
      return { file: null, error: "validation error: heartbeat requires target_thread_id" };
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
    .filter((entry) => entry.isDirectory() && idError(entry.name) === null)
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

/** A local write never names another machine as the owner (mirrors `validate_local_sidecar_owner`). */
function refuseForeignSidecarNode(sidecar: JsonObject, machine: string): void {
  const node = sidecar.node;
  if (node === undefined) return;
  if (typeof node !== "string" || !node) throw new ApiError(400, "sidecar: node must name this machine");
  if (node !== machine) throw new ApiError(409, `owned by ${node}`);
}

/** Executes `/api/automations[/:id]` directly against `$CODEX_HOME` when `ragon web` is not serving it. */
export function localAutomationsRequest(
  codexHome: string,
  machine: string,
  method: AutomationHttpMethod,
  routePath: string,
  body?: unknown,
  nowMs = Date.now(),
  alreadyLocked = false,
): unknown {
  if (method === "GET" && routePath === "/api/automations") {
    const nextDue = loadNextDue(codexHome);
    return {
      machine,
      automations: listAll(codexHome).map((item) => viewItem(item, machine, nextDue)),
    };
  }
  if (method === "POST" && routePath === "/api/automations") {
    if (!isObject(body)) throw new ApiError(400, "send an automation as JSON");
    for (const key of Object.keys(body)) {
      if (FORBIDDEN_PERMISSION_KEYS.has(key)) {
        throw new ApiError(400, `cannot change sandbox or approval permissions (\`${key}\`)`);
      }
    }
    const kind = body.kind === "heartbeat" ? "heartbeat" : body.kind === "cron" ? "cron" : null;
    if (!kind) throw new ApiError(400, "kind must be cron or heartbeat");
    const name = typeof body.name === "string" ? body.name.trim() : "";
    if (!name) throw new ApiError(400, "name must be non-empty");
    if (typeof body.prompt !== "string") throw new ApiError(400, "prompt is required");
    const prompt = body.prompt;
    const status = body.status === "PAUSED" ? "PAUSED" : body.status === "ACTIVE" ? "ACTIVE" : null;
    if (!status) throw new ApiError(400, "status must be ACTIVE or PAUSED");
    if (typeof body.rrule !== "string") throw new ApiError(400, "rrule is required");
    const rrule = body.rrule.trim();
    const rruleErr = validateRrule(rrule);
    if (rruleErr) throw new ApiError(400, rruleErr);
    const cwds = Array.isArray(body.cwds) && body.cwds.every((c) => typeof c === "string") ? (body.cwds as string[]) : null;
    if (!cwds) throw new ApiError(400, "cwds must be an array of strings");
    if (cwds.some((c) => !c.trim())) throw new ApiError(400, "cwds must not contain empty paths");
    if (kind === "cron" && Array.from(prompt).length > MAX_STANDALONE_PROMPT_CHARS) {
      throw new ApiError(400, `the prompt is longer than ${MAX_STANDALONE_PROMPT_CHARS} characters`);
    }
    if (cwds.length > MAX_PROJECTS_PER_AUTOMATION) throw new ApiError(400, `at most ${MAX_PROJECTS_PER_AUTOMATION} projects per automation`);
    if (body.destination !== undefined && body.destination !== null && body.destination !== "thread" && body.destination !== "local") {
      throw new ApiError(400, "destination must be thread or local");
    }

    const requestedId = typeof body.id === "string" && body.id.trim() ? body.id.trim() : null;
    if (requestedId) {
      const idErr = idError(requestedId);
      if (idErr) throw new ApiError(400, idErr);
    }
    const id = requestedId ?? makeAutomationId(name);
    const idErr = idError(id);
    if (idErr) throw new ApiError(400, idErr);

    if (kind === "heartbeat") {
      if (typeof body.target_thread_id !== "string" || !body.target_thread_id.trim()) {
        throw new ApiError(400, "validation error: heartbeat requires target_thread_id");
      }
      if (body.destination !== undefined && body.destination !== null && body.destination !== "thread") {
        throw new ApiError(400, `validation error: heartbeat destination must be 'thread', got '${String(body.destination)}'`);
      }
      const hbErr = validateHeartbeatPrompt(id, prompt);
      if (hbErr) throw new ApiError(400, hbErr);
    }

    let sidecar: JsonObject = {};
    if (body.sidecar !== undefined && body.sidecar !== null) {
      if (!isObject(body.sidecar)) throw new ApiError(400, "sidecar must be an object");
      const sanitized = sanitizeSidecarInput(body.sidecar);
      if (sanitized.error) throw new ApiError(400, sanitized.error);
      sidecar = sanitized.sidecar;
      refuseForeignSidecarNode(sidecar, machine);
    }
    if (typeof sidecar.node !== "string" || !sidecar.node.trim()) sidecar.node = machine;
    const sidecarErr = validateSidecar(sidecar);
    if (sidecarErr) throw new ApiError(400, sidecarErr);

    const sanitizedExtra = filterExtraTable(body.extra);

    return withStoreLock(codexHome, alreadyLocked, () => {
      const existing = listAll(codexHome);
      if (existing.some((item) => item.id === id)) {
        throw new ApiError(400, `validation error: automation \`${id}\` already exists`);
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
          throw new ApiError(409, `${limit} active ${kind} automations on this machine is the limit`);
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
      if (checked.error) throw new ApiError(400, checked.error);
      atomicWrite(path.join(codexHome, "automations", id, "automation.toml"), renderedToml);
      atomicWrite(path.join(codexHome, "ragon-automations", id, "ragon.toml"), `${stringifyToml(sidecar).trimEnd()}\n`);
      const created = loadOne(codexHome, id);
      if (!created) throw new ApiError(500, "could not load created automation");
      return { automation: viewItem(created, machine, loadNextDue(codexHome)) };
    });
  }

  const itemMatch = /^\/api\/automations\/([^/]+)$/.exec(routePath);
  if (itemMatch) {
    const id = decodeURIComponent(itemMatch[1]);
    const idErr = idError(id);
    if (idErr) throw new ApiError(400, idErr);

    if (method === "PATCH") {
      if (!isObject(body)) throw new ApiError(400, "send a patch as JSON");
      for (const key of Object.keys(body)) {
        if (FORBIDDEN_PERMISSION_KEYS.has(key)) {
          throw new ApiError(400, `cannot change sandbox or approval permissions (\`${key}\`)`);
        }
      }
      return withStoreLock(codexHome, alreadyLocked, () => {
        const current = loadOne(codexHome, id);
        if (!current) throw new ApiError(404, `not found: ${id}`);
        const owner = typeof current.sidecar.node === "string" && current.sidecar.node ? current.sidecar.node : machine;
        if (owner !== machine) throw new ApiError(409, `owned by ${owner}`);
        if (!current.file || current.rawToml === null) {
          throw new ApiError(409, "the automation file is invalid; fix the file first");
        }

        const nextKind = typeof body.kind === "string" ? body.kind : String(current.file.kind);
        if (nextKind !== "cron" && nextKind !== "heartbeat") throw new ApiError(400, "kind must be cron or heartbeat");
        const nextPrompt = typeof body.prompt === "string" ? body.prompt : String(current.file.prompt);
        const nextCwds = Array.isArray(body.cwds) ? (body.cwds as string[]) : (current.file.cwds as string[]);
        if (nextKind === "cron" && Array.from(nextPrompt).length > MAX_STANDALONE_PROMPT_CHARS) {
          throw new ApiError(400, `the prompt is longer than ${MAX_STANDALONE_PROMPT_CHARS} characters`);
        }
        if (nextCwds.length > MAX_PROJECTS_PER_AUTOMATION) throw new ApiError(400, `at most ${MAX_PROJECTS_PER_AUTOMATION} projects per automation`);
        if (typeof body.rrule === "string") {
          const rruleErr = validateRrule(body.rrule);
          if (rruleErr) throw new ApiError(400, rruleErr);
        }
        if (body.destination !== undefined && body.destination !== null && body.destination !== "thread" && body.destination !== "local") {
          throw new ApiError(400, "destination must be thread or local");
        }
        if (nextKind === "heartbeat" && (body.prompt !== undefined || body.kind !== undefined)) {
          const hbErr = validateHeartbeatPrompt(id, nextPrompt);
          if (hbErr) throw new ApiError(400, hbErr);
        }

        let mergedSidecar: JsonObject | null = null;
        if (body.sidecar !== undefined) {
          if (!isObject(body.sidecar)) throw new ApiError(400, "sidecar must be an object");
          const sanitized = sanitizeSidecarInput(body.sidecar);
          if (sanitized.error) throw new ApiError(400, sanitized.error);
          refuseForeignSidecarNode(sanitized.sidecar, machine);
          mergedSidecar = { ...current.sidecar, ...sanitized.sidecar };
        }

        const nextStatus = typeof body.status === "string" ? body.status : String(current.file.status);
        if (nextStatus !== "ACTIVE" && nextStatus !== "PAUSED") throw new ApiError(400, "status must be ACTIVE or PAUSED");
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
            throw new ApiError(409, `${limit} active ${nextKind} automations on this machine is the limit`);
          }
        }

        const updates: Record<string, unknown> = {};
        for (const key of ["kind", "name", "prompt", "status", "cwds", "model", "reasoning_effort", "target_thread_id", "destination"]) {
          if (body[key] !== undefined && body[key] !== null) updates[key] = body[key];
        }
        if (typeof body.rrule === "string") {
          updates.rrule = preserveRrulePrefix(String(current.file.rrule), body.rrule);
        }
        for (const [k, v] of Object.entries(filterExtraTable(body.extra))) {
          updates[k] = v;
        }
        updates.updated_at = nowMs;

        const nextToml = patchTomlPreservingFormat(current.rawToml, updates);
        const checked = parseAutomationToml(id, nextToml);
        if (checked.error) throw new ApiError(400, checked.error);
        atomicWrite(path.join(codexHome, "automations", id, "automation.toml"), nextToml);
        if (mergedSidecar) {
          atomicWrite(path.join(codexHome, "ragon-automations", id, "ragon.toml"), `${stringifyToml(mergedSidecar).trimEnd()}\n`);
        }
        const updated = loadOne(codexHome, id);
        if (!updated) throw new ApiError(500, "could not load updated automation");
        return { automation: viewItem(updated, machine, loadNextDue(codexHome)) };
      });
    }

    if (method === "DELETE") {
      return withStoreLock(codexHome, alreadyLocked, () => {
        const current = loadOne(codexHome, id);
        if (!current) throw new ApiError(404, `not found: ${id}`);
        const owner = typeof current.sidecar.node === "string" && current.sidecar.node ? current.sidecar.node : machine;
        if (owner !== machine) throw new ApiError(409, `owned by ${owner}`);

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

  throw new ApiError(404, "no such automations route");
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

function makeRunId(nowMs: number): string {
  return `run-${nowMs}-${crypto.randomBytes(3).toString("hex")}`;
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
  const auto = loadOne(codexHome, record.automation_id);
  for (const cwd of stringList(auto?.file?.cwds)) {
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

function formatReportText(displayName: string, project: string, summary: string, link: string): string {
  const header = project ? `**${displayName}** (${project})` : `**${displayName}**`;
  const body = `${header}\n${summary}`;
  const footer = `\n${link}`;
  if ([...body].length + [...footer].length <= REPORT_CHARS) return `${body}${footer}`;
  const keep = Math.max(0, REPORT_CHARS - [...footer].length - 1);
  return `${[...body].slice(0, keep).join("")}\u2026${footer}`;
}

function localReports(codexHome: string, machine: string, afterMs: number, airgapped: boolean) {
  if (airgapped) return { reports: [], latest: afterMs, airgapped: true };
  const runs = listPersistedLocalRuns(codexHome)
    .filter((rec) => stampOfRun(rec) > afterMs)
    .sort((a, b) => stampOfRun(a) - stampOfRun(b) || a.run_id.localeCompare(b.run_id));
  const automations = new Map(listAll(codexHome).map((a) => [a.id, a]));
  let latest = afterMs;
  const reports: Record<string, unknown>[] = [];
  for (const record of runs) {
    if (!["done", "failed", "timed_out", "needs_approval", "skipped"].includes(record.state)) continue;
    if (record.automation_id === "night-shift" || Boolean(record.night_task_id)) continue;
    const auto = automations.get(record.automation_id);
    if (!auto) continue;
    if (auto.sidecar.kind === "night") continue;
    if ((auto.sidecar.node && auto.sidecar.node !== machine) || (record.machine && record.machine !== machine)) continue;
    const notify = typeof auto.sidecar.notify === "string" ? auto.sidecar.notify : "findings";
    const wanted = notify === "never"
      ? false
      : notify === "always"
        ? record.state !== "skipped" || !record.archived
        : Boolean(record.findings) || (record.state === "skipped" && !record.archived) || record.state === "needs_approval";
    const stamp = stampOfRun(record);
    if (stamp > latest) latest = stamp;
    if (wanted) {
      const displayName = (typeof auto.file?.name === "string" && auto.file.name.trim()) || record.automation_id;
      const project = stringList(auto.file?.cwds).filter(Boolean).map((c) => path.basename(c)).join(", ");
      const summary = reportSummary(record);
      const link = `ragon://automations/${record.run_id}`;
      reports.push({
        run_id: record.run_id,
        automation_id: record.automation_id,
        name: auto.file?.name ?? null,
        state: record.state,
        findings: record.findings,
        final_message: record.final_message ?? null,
        error: record.error ?? null,
        skip_reason: record.skip_reason ?? null,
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
    const nextDue = loadNextDue(codexHome);
    return {
      machine,
      automations: listAll(codexHome).map((item) => viewItem(item, machine, nextDue)),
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
    return localReports(codexHome, machine, after, airgapped);
  }
  if (req.method === "POST" && segments.length === 3 && segments[0] === "runs") {
    const [, runId, action] = segments;
    const record = findLocalRun(codexHome, runId, machine);
    if (!record) throw new ApiError(404, `not found: ${runId}`);
    if (record.machine && record.machine !== machine) throw new ApiError(409, `owned by ${record.machine}`);
    const auto = loadOne(codexHome, record.automation_id);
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
  if (
    (req.method === "POST" && segments.length === 0) ||
    ((req.method === "PATCH" || req.method === "DELETE") && segments.length === 1)
  ) {
    return withStoreLockAsync(codexHome, () => localAutomationsRequest(codexHome, machine, req.method, ROUTE + rest, req.body, nowMs, true));
  }

  if (req.method === "POST" && segments.length === 2 && segments[1] === "run") {
    const id = segments[0];
    validateId(id);
    const current = loadOne(codexHome, id);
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
    const cwd = stringList(current.file.cwds)[0] || home;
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

  const web = await tryWebRequest(codexHome, request, env);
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
  private readonly seenRuns = new Set<string>();

  constructor(
    private readonly deps: {
      codexHome: () => string | null;
      home: string;
      airgappedOn: () => Promise<boolean>;
      onNotify: (notice: AutomationNotification) => void;
      env?: NodeJS.ProcessEnv;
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
        request: { method: "GET", path: `${ROUTE}/reports?after=${queryAfter}` },
        env: this.deps.env,
      })) as typeof response;
    } catch {
      if (initial) this.afterMs = now;
      return;
    }

    if (response?.airgapped === true) {
      this.afterMs = Math.max(queryAfter, typeof response.latest === "number" ? response.latest : now);
      return;
    }

    const reports = Array.isArray(response?.reports) ? response.reports : [];
    const latest = typeof response?.latest === "number" ? response.latest : queryAfter;
    if (initial) {
      // Seed watermark on app start without replaying historical runs from before the app opened.
      this.afterMs = Math.max(latest, now);
      for (const item of reports) {
        if (typeof item.run_id === "string") this.seenRuns.add(item.run_id);
      }
      return;
    }

    this.afterMs = Math.max(queryAfter, latest);
    for (const item of reports) {
      const runId = typeof item.run_id === "string" ? item.run_id : "";
      if (!runId || this.seenRuns.has(runId)) continue;
      this.seenRuns.add(runId);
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