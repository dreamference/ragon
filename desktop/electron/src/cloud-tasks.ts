// Desktop cloud tasks over the primary node's `/backend-api/wham/*` routes
// (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.5; tracker #896).
//
// Gated behind `[features] remote_sessions = true` in `$CODEX_HOME/config.toml` (off by default).
// All network traffic stays in the main process: HTTPS requires the node's pinned CA certificate
// (`pinnedHttps`), plain HTTP is allowed on loopback only, and vendor cloud hosts are refused.

import fs from "node:fs";
import http from "node:http";
import path from "node:path";

import type {
  CloudCreateInput,
  CloudEnvironment,
  CloudEnvironmentsAnswer,
  CloudTaskRef,
  CloudTaskRow,
  CloudTasksAnswer,
  CloudTaskSnapshot,
  CloudTaskStatus,
} from "../../shared/cloud-tasks";
import { gateCaFrom } from "./admin-connection";
import { remoteSessionsEnabled } from "./bridge";
import { pinnedHttps, type AdminReply, type AdminRequest, type AdminTransport } from "./admin-forward";
import { parseToml } from "./toml";

const DEFAULT_BASE_URL = "http://127.0.0.1:8000/backend-api";
const CLOUD_URL_ENV = "CODEX_CLOUD_TASKS_BASE_URL";
const API_KEY_ENV = "RAGON_API_KEY";
const CA_ENV = "CODEX_CA_CERTIFICATE";
const SWITCH_OFF_MESSAGE = "Remote sessions are switched off.";
const BAD_URL_MESSAGE = "The cloud tasks address must be an HTTPS primary node or loopback HTTP.";
const NOT_SIGNED_IN_MESSAGE = "Not signed in. Sign in to your Ragon node first.";
const MISSING_PIN_MESSAGE = "The primary node's certificate is not pinned.";

const ID_RE = /^[A-Za-z0-9_-]{1,64}$/;
const NODE_ID_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
const BRANCH_RE = /^[A-Za-z0-9][A-Za-z0-9._/-]{0,199}$/;
const PROMPT_MAX_BYTES = 64 * 1024;
const LABEL_MAX_CHARS = 100;
const TITLE_MAX_CHARS = 200;
/** How many earlier tasks the location menu asks for at a time, newest first. */
const TASK_ROWS = 20;
const CURSOR_MAX_CHARS = 256;
const CLOUD_REPLY_MAX = 16 * 1024 * 1024;
const LOOPBACK_TIMEOUT_MS = 20_000;

const VENDOR_HOSTS = [
  "chatgpt.com",
  "chat.openai.com",
  "chatgpt-staging.com",
  "openai.com",
  "oaistatic.com",
  "oaiusercontent.com",
];

export interface CloudClientOptions {
  env?: NodeJS.ProcessEnv;
  httpsTransport?: AdminTransport;
  httpTransport?: AdminTransport;
}

function readText(file: string): string | null {
  try {
    return fs.readFileSync(file, "utf8");
  } catch {
    return null;
  }
}

export function readConfig(codexHome: string | null): Record<string, unknown> | null {
  if (!codexHome) return null;
  const raw = readText(path.join(codexHome, "config.toml"));
  if (raw === null) return null;
  try {
    const parsed = parseToml(raw);
    return typeof parsed === "object" && parsed !== null ? (parsed as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

function isLoopbackHost(hostname: string): boolean {
  const clean = hostname.replace(/^\[|\]$/g, "").toLowerCase();
  if (clean === "localhost" || clean === "::1") return true;
  if (/^127(?:\.\d{1,3}){3}$/.test(clean)) {
    return clean.split(".").every((part) => Number(part) <= 255);
  }
  return false;
}

function isVendorCloudHost(hostname: string): boolean {
  const clean = hostname.replace(/\.+$/, "").toLowerCase();
  return VENDOR_HOSTS.some((vendor) => clean === vendor || clean.endsWith(`.${vendor}`));
}

/**
 * Validates and normalizes the cloud tasks `/backend-api` base URL: allows an HTTPS primary gate
 * or loopback HTTP, and refuses vendor cloud hosts, credentials, queries, fragments and `..`.
 */
export function validateCloudBaseUrl(input: string): string {
  if (
    !input ||
    input.trim() !== input ||
    input.includes("?") ||
    input.includes("#") ||
    /[\s\x00-\x1f\x7f]/.test(input)
  ) {
    throw new Error(BAD_URL_MESSAGE);
  }
  // `new URL` resolves `..` away, so a climbing path is refused before parsing.
  if (input.split(/[\\/]/).some((segment) => /^(?:\.|%2e){2}$/i.test(segment))) throw new Error(BAD_URL_MESSAGE);
  let url: URL;
  try {
    url = new URL(input);
  } catch {
    throw new Error(BAD_URL_MESSAGE);
  }
  if (url.username || url.password || url.search || url.hash) throw new Error(BAD_URL_MESSAGE);
  const host = url.hostname.replace(/\.+$/, "").toLowerCase();
  if (!host || isVendorCloudHost(host)) throw new Error(BAD_URL_MESSAGE);
  const loopback = isLoopbackHost(host);
  if (url.protocol !== "https:" && !(url.protocol === "http:" && loopback)) {
    throw new Error(BAD_URL_MESSAGE);
  }
  const segments = url.pathname.split("/").filter(Boolean);
  const basePath = segments.length === 0 ? "/backend-api" : `/${segments.join("/")}`;
  return `${url.origin}${basePath}`;
}

interface ResolvedAuth {
  token: string;
  activeNodeId: string | null;
}

/** Reads the bearer token from `RAGON_API_KEY` or `$CODEX_HOME/auth.json` (`local::bearer`). */
export function readCloudAuth(codexHome: string | null, env: NodeJS.ProcessEnv = process.env): ResolvedAuth | null {
  const fromEnv = env[API_KEY_ENV]?.trim();
  let activeNodeId: string | null = null;
  let fileToken: string | null = null;

  if (codexHome) {
    const raw = readText(path.join(codexHome, "auth.json"));
    if (raw !== null) {
      try {
        const doc = JSON.parse(raw) as Record<string, unknown>;
        let entry: Record<string, unknown> | null = doc;
        if (doc.entries !== undefined) {
          const entries = doc.entries;
          const active = typeof doc.active === "string" && NODE_ID_RE.test(doc.active) ? doc.active : null;
          activeNodeId = active;
          entry =
            active && typeof entries === "object" && entries !== null && Object.hasOwn(entries, active)
              ? ((entries as Record<string, unknown>)[active] as Record<string, unknown>)
              : null;
        }
        if (entry && typeof entry === "object") {
          const apiKey = typeof entry.OPENAI_API_KEY === "string" && entry.OPENAI_API_KEY.length > 0 ? entry.OPENAI_API_KEY : null;
          const tokens = entry.tokens as Record<string, unknown> | undefined;
          const access = typeof tokens?.access_token === "string" && tokens.access_token.length > 0 ? tokens.access_token : null;
          fileToken = apiKey ?? access;
        }
      } catch {
        // Unreadable auth.json fails closed below unless RAGON_API_KEY is set.
      }
    }
  }

  const token = fromEnv || fileToken;
  if (!token || /[\r\n\0]/.test(token)) return null;
  return { token, activeNodeId };
}

function readPemFile(file: string): string | null {
  const pem = readText(file);
  return pem && pem.includes("BEGIN CERTIFICATE") ? pem : null;
}

function resolvePinnedCa(
  codexHome: string | null,
  localHome: string,
  baseUrl: URL,
  activeNodeId: string | null,
  env: NodeJS.ProcessEnv,
): string | null {
  const explicit = env[CA_ENV]?.trim();
  if (explicit) return readPemFile(explicit);
  if (codexHome && activeNodeId) {
    const pinned = gateCaFrom(codexHome, activeNodeId, baseUrl);
    if (pinned) return pinned;
  }
  if (isLoopbackHost(baseUrl.hostname) && localHome) {
    return readPemFile(path.join(localHome, ".local", "share", "dreamference", "tls", "ca.pem"));
  }
  return null;
}

export const loopbackHttp: AdminTransport = (request: AdminRequest): Promise<AdminReply> =>
  new Promise((resolve, reject) => {
    const url = new URL(request.url);
    if (url.protocol !== "http:" || !isLoopbackHost(url.hostname)) {
      return reject(new Error(BAD_URL_MESSAGE));
    }
    const host = url.hostname.replace(/^\[|\]$/g, "");
    const replyCap = request.maxBytes ?? CLOUD_REPLY_MAX;
    let settled = false;
    const finish = (fn: () => void) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      fn();
    };
    const req = http.request(
      {
        method: request.method,
        host,
        port: Number(url.port || 80),
        path: `${url.pathname}${url.search}`,
        headers: { ...request.headers, Host: url.host },
      },
      (res) => {
        const chunks: Buffer[] = [];
        let total = 0;
        res.on("data", (chunk: Buffer) => {
          total += chunk.length;
          if (total > replyCap) {
            req.destroy();
            finish(() => reject(new Error("The cloud task response exceeded the size limit.")));
            return;
          }
          chunks.push(chunk);
        });
        res.on("end", () =>
          finish(() =>
            resolve({
              status: res.statusCode ?? 0,
              body: Buffer.concat(chunks).toString("utf8"),
            }),
          ),
        );
        res.on("aborted", () => finish(() => reject(new Error("The primary node closed the connection."))));
        res.on("error", () => finish(() => reject(new Error("The primary node could not be reached."))));
      },
    );
    const timer = setTimeout(() => {
      req.destroy();
      finish(() => reject(new Error("The primary node did not answer in time.")));
    }, LOOPBACK_TIMEOUT_MS);
    req.once("error", () => finish(() => reject(new Error("The primary node could not be reached."))));
    req.end(request.body ?? undefined);
  });

async function requestCloudJson(
  codexHome: string | null,
  localHome: string,
  method: "GET" | "POST",
  tailPath: string,
  payload: unknown | null,
  options: CloudClientOptions = {},
): Promise<{ status: number; data: unknown }> {
  const env = options.env ?? process.env;
  const config = readConfig(codexHome);
  const configured = typeof config?.chatgpt_base_url === "string" ? config.chatgpt_base_url.trim() : "";
  const rawBase = env[CLOUD_URL_ENV]?.trim() || configured || DEFAULT_BASE_URL;
  const base = validateCloudBaseUrl(rawBase);
  const baseUrl = new URL(base);

  const auth = readCloudAuth(codexHome, env);
  if (!auth) throw new Error(NOT_SIGNED_IN_MESSAGE);

  const body = payload === null ? null : JSON.stringify(payload);
  const headers: Record<string, string> = {
    Authorization: `Bearer ${auth.token}`,
    Accept: "application/json",
    ...(body !== null
      ? {
          "Content-Type": "application/json",
          "Content-Length": String(Buffer.byteLength(body, "utf8")),
        }
      : {}),
  };

  const fullUrl = `${base}${tailPath}`;
  let reply: AdminReply;
  if (baseUrl.protocol === "https:") {
    const ca = resolvePinnedCa(codexHome, localHome, baseUrl, auth.activeNodeId, env);
    if (!ca) throw new Error(MISSING_PIN_MESSAGE);
    const transport = options.httpsTransport ?? pinnedHttps;
    const node = auth.activeNodeId, operatorCa = !!env[CA_ENV]?.trim();
    reply = await transport({ method, url: fullUrl, ca, node, operatorCa, headers, body, maxBytes: CLOUD_REPLY_MAX });
  } else {
    const transport = options.httpTransport ?? loopbackHttp;
    reply = await transport({ method, url: fullUrl, ca: "", node: null, headers, body, maxBytes: CLOUD_REPLY_MAX });
  }

  let data: unknown = null;
  if (reply.body.trim()) {
    try {
      data = JSON.parse(reply.body);
    } catch {
      throw new Error(`The primary node returned invalid JSON (${reply.status}).`);
    }
  }
  return { status: reply.status, data };
}

function errorMessage(data: unknown, fallback: string): string {
  if (typeof data === "object" && data !== null) {
    const err = (data as Record<string, unknown>).error;
    if (typeof err === "string" && err.trim()) return err.trim();
    if (typeof err === "object" && err !== null) {
      const msg = (err as Record<string, unknown>).message;
      if (typeof msg === "string" && msg.trim()) return msg.trim();
    }
  }
  return fallback;
}

function parseEnvironment(raw: unknown): CloudEnvironment | null {
  if (typeof raw !== "object" || raw === null) return null;
  const row = raw as Record<string, unknown>;
  const id = typeof row.id === "string" && ID_RE.test(row.id) ? row.id : null;
  const label = typeof row.label === "string" ? row.label.trim() : "";
  if (!id || !label || label.length > LABEL_MAX_CHARS) return null;
  return {
    id,
    label,
    isPinned: row.is_pinned === true,
    taskCount: typeof row.task_count === "number" && Number.isFinite(row.task_count) ? Math.max(0, Math.floor(row.task_count)) : 0,
  };
}

/** Lists cloud execution environments when `[features] remote_sessions` is switched on. */
export async function listCloudEnvironments(
  codexHome: string | null,
  localHome: string,
  options: CloudClientOptions = {},
): Promise<CloudEnvironmentsAnswer> {
  if (!remoteSessionsEnabled(codexHome)) {
    return { enabled: false, environments: [], error: null };
  }
  try {
    const { status, data } = await requestCloudJson(codexHome, localHome, "GET", "/wham/environments", null, options);
    if (status !== 200) {
      return { enabled: true, environments: [], error: errorMessage(data, `Cloud environments unavailable (${status}).`) };
    }
    const rows = Array.isArray(data)
      ? data
      : typeof data === "object" && data !== null && Array.isArray((data as Record<string, unknown>).environments)
        ? ((data as Record<string, unknown>).environments as unknown[])
        : [];
    const environments = rows.map(parseEnvironment).filter((item): item is CloudEnvironment => item !== null);
    return { enabled: true, environments, error: null };
  } catch (error) {
    return {
      enabled: true,
      environments: [],
      error: error instanceof Error ? error.message : String(error),
    };
  }
}

export function validBranchName(branch: string): boolean {
  return BRANCH_RE.test(branch) && !branch.includes("..");
}

function firstTitleLine(prompt: string): string {
  return (prompt.trim().split(/\r?\n/)[0] ?? "").slice(0, 80);
}

/** Submits a new cloud task on the chosen environment and branch. */
export async function createCloudTask(
  codexHome: string | null,
  localHome: string,
  input: CloudCreateInput,
  options: CloudClientOptions = {},
): Promise<CloudTaskSnapshot> {
  if (!remoteSessionsEnabled(codexHome)) throw new Error(SWITCH_OFF_MESSAGE);
  if (typeof input?.environmentId !== "string" || !ID_RE.test(input.environmentId)) {
    throw new Error("Choose a valid cloud environment.");
  }
  const environmentLabel =
    typeof input.environmentLabel === "string" && input.environmentLabel.trim()
      ? input.environmentLabel.trim().slice(0, LABEL_MAX_CHARS)
      : input.environmentId;
  const branch = typeof input.branch === "string" && input.branch.trim() ? input.branch.trim() : "main";
  if (!validBranchName(branch)) {
    throw new Error("Choose a valid Git branch name.");
  }
  const prompt = typeof input.prompt === "string" ? input.prompt : "";
  if (!prompt.trim() || Buffer.byteLength(prompt, "utf8") > PROMPT_MAX_BYTES) {
    throw new Error("The task prompt is missing or too long.");
  }

  const payload = {
    new_task: {
      environment_id: input.environmentId,
      branch,
    },
    input_items: [
      {
        type: "message",
        role: "user",
        content: [{ content_type: "text", text: prompt }],
      },
    ],
  };

  const { status, data } = await requestCloudJson(codexHome, localHome, "POST", "/wham/tasks", payload, options);
  if (status !== 200 || typeof data !== "object" || data === null) {
    throw new Error(errorMessage(data, `Cloud task submission failed (${status}).`));
  }
  const record = data as Record<string, unknown>;
  const nested = typeof record.task === "object" && record.task !== null ? (record.task as Record<string, unknown>).id : undefined;
  const id = typeof record.id === "string" ? record.id : typeof nested === "string" ? nested : "";
  if (!ID_RE.test(id)) {
    throw new Error("The primary node returned an invalid cloud task identifier.");
  }

  return {
    id,
    environmentId: input.environmentId,
    environmentLabel,
    branch,
    prompt,
    title: firstTitleLine(prompt),
    status: "pending",
    assistantMessages: [],
    diff: "",
    error: null,
  };
}

function normalizeTaskStatus(raw: unknown): CloudTaskStatus {
  switch (raw) {
    case "in_progress":
    case "running":
      return "in_progress";
    case "completed":
    case "ready":
    case "applied":
      return "completed";
    case "failed":
    case "error":
      return "failed";
    default:
      return "pending";
  }
}

function extractMessages(items: unknown): string[] {
  if (!Array.isArray(items)) return [];
  const out: string[] = [];
  for (const item of items) {
    if (typeof item !== "object" || item === null) continue;
    const rec = item as Record<string, unknown>;
    if (rec.type !== "message" || !Array.isArray(rec.content)) continue;
    const parts = rec.content
      .map((part) => (typeof part === "string" ? part : typeof part === "object" && part !== null && typeof (part as Record<string, unknown>).text === "string" ? ((part as Record<string, string>).text) : ""))
      .filter(Boolean);
    if (parts.length > 0) out.push(parts.join("\n"));
  }
  return out;
}

function extractDiff(turn: unknown): string {
  if (typeof turn !== "object" || turn === null) return "";
  const items = (turn as Record<string, unknown>).output_items;
  if (!Array.isArray(items)) return "";
  for (const item of items) {
    if (typeof item !== "object" || item === null) continue;
    const outputDiff = (item as Record<string, unknown>).output_diff;
    if (typeof outputDiff === "object" && outputDiff !== null) {
      const diff = (outputDiff as Record<string, unknown>).diff;
      if (typeof diff === "string") return diff;
    }
  }
  return "";
}

function parseTaskRow(raw: unknown): CloudTaskRow | null {
  if (typeof raw !== "object" || raw === null) return null;
  const row = raw as Record<string, unknown>;
  if (typeof row.id !== "string" || !ID_RE.test(row.id) || row.archived === true) return null;
  const display = (row.task_status_display ?? {}) as Record<string, unknown>;
  const turn = (display.latest_turn_status_display ?? {}) as Record<string, unknown>;
  const title = typeof row.title === "string" ? row.title.trim() : "";
  const label = typeof display.environment_label === "string" ? display.environment_label.trim() : "";
  return {
    id: row.id,
    title: (title || row.id).slice(0, TITLE_MAX_CHARS),
    environmentLabel: label.slice(0, LABEL_MAX_CHARS),
    status: normalizeTaskStatus(turn.turn_status),
  };
}

/** Lists a page of the user's cloud tasks at the primary, the newest first, so one can be opened again. */
export async function listCloudTasks(
  codexHome: string | null,
  localHome: string,
  /** The `cursor` of the page before; null for the newest tasks. */
  cursor: string | null,
  options: CloudClientOptions = {},
): Promise<CloudTasksAnswer> {
  if (!remoteSessionsEnabled(codexHome)) return { enabled: false, tasks: [], cursor: null, error: null };
  try {
    const page = cursor === null ? "" : `&cursor=${encodeURIComponent(cursor)}`;
    const { status, data } = await requestCloudJson(codexHome, localHome, "GET", `/wham/tasks/list?limit=${TASK_ROWS}${page}`, null, options);
    if (status !== 200) {
      return { enabled: true, tasks: [], cursor: null, error: errorMessage(data, `Cloud tasks unavailable (${status}).`) };
    }
    const reply = typeof data === "object" && data !== null ? (data as Record<string, unknown>) : {};
    const items = reply.items;
    const tasks = (Array.isArray(items) ? items : []).map(parseTaskRow).filter((row): row is CloudTaskRow => row !== null);
    // A page that names itself as the next one would be offered for ever.
    const next = reply.cursor;
    const more = typeof next === "string" && next !== "" && next.length <= CURSOR_MAX_CHARS && next !== cursor;
    return { enabled: true, tasks, cursor: more ? next : null, error: null };
  } catch (error) {
    return { enabled: true, tasks: [], cursor: null, error: error instanceof Error ? error.message : String(error) };
  }
}

/** Reads the latest status, assistant turns and diff of a submitted cloud task. */
export async function readCloudTask(
  codexHome: string | null,
  localHome: string,
  task: CloudTaskRef,
  options: CloudClientOptions = {},
): Promise<CloudTaskSnapshot> {
  if (!remoteSessionsEnabled(codexHome)) throw new Error(SWITCH_OFF_MESSAGE);
  if (typeof task?.id !== "string" || !ID_RE.test(task.id)) {
    throw new Error("Invalid cloud task identifier.");
  }
  const { status, data } = await requestCloudJson(
    codexHome,
    localHome,
    "GET",
    `/wham/tasks/${encodeURIComponent(task.id)}`,
    null,
    options,
  );
  if (status !== 200 || typeof data !== "object" || data === null) {
    throw new Error(errorMessage(data, `Cloud task status failed (${status}).`));
  }
  const details = data as Record<string, unknown>;
  const assistantTurn =
    typeof details.current_assistant_turn === "object" && details.current_assistant_turn !== null
      ? (details.current_assistant_turn as Record<string, unknown>)
      : null;
  const userTurn =
    typeof details.current_user_turn === "object" && details.current_user_turn !== null
      ? (details.current_user_turn as Record<string, unknown>)
      : null;

  const userPrompts = extractMessages(userTurn?.input_items);
  const prompt = userPrompts[0] ?? task.prompt ?? "";
  const turnStatus = normalizeTaskStatus(assistantTurn?.turn_status);
  const assistantMessages = extractMessages(assistantTurn?.output_items);
  const diff = extractDiff(details.current_diff_task_turn);
  const rawError = assistantTurn?.error;
  const error =
    typeof rawError === "object" && rawError !== null && typeof (rawError as Record<string, unknown>).message === "string"
      ? ((rawError as Record<string, string>).message)
      : turnStatus === "failed"
        ? "The cloud task failed."
        : null;

  return {
    id: task.id,
    environmentId: typeof task.environmentId === "string" ? task.environmentId : "",
    environmentLabel: typeof task.environmentLabel === "string" && task.environmentLabel ? task.environmentLabel : task.environmentId,
    branch: typeof task.branch === "string" ? task.branch : "",
    prompt,
    title: firstTitleLine(prompt),
    status: turnStatus,
    assistantMessages,
    diff,
    error,
  };
}
