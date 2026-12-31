// Parsing, validation, permission resolution and request formatting for the
// `codex_app.automation_update` dynamic tool (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §1.3, §3.3, §5, §6.3).
// Pure: no DOM, no network.

export const AUTOMATION_NAMESPACE = "codex_app";
export const AUTOMATION_TOOL = "automation_update";

const MAX_ID_LEN = 128;
const MAX_SLUG_LEN = 121;
const MAX_STANDALONE_PROMPT_CHARS = 32_000;
const HEARTBEAT_ENVELOPE_LIMIT = 3_600;
const HEARTBEAT_SAMPLE_TIME_ISO = "2026-12-31T23:59:59.999999999+00:00";
const MAX_PROJECTS = 10;
const utf8Encoder = new TextEncoder();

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

const KNOWN_ARG_KEYS = new Set([
  "mode",
  "id",
  "version",
  "kind",
  "name",
  "prompt",
  "status",
  "rrule",
  "cwds",
  "cwd",
  "model",
  "reasoningEffort",
  "reasoning_effort",
  "executionEnvironment",
  "execution_environment",
  "targetThreadId",
  "target_thread_id",
  "destination",
  "createdAt",
  "created_at",
  "updatedAt",
  "updated_at",
  "extra",
  "sidecar",
]);

export interface CreateSummary {
  name: string;
  kind: "cron" | "heartbeat";
  status: "ACTIVE" | "PAUSED";
  rrule: string;
  prompt: string;
  cwds: string[];
  runIn: "local" | "worktree" | null;
  model: string | null;
  reasoningEffort: string | null;
}

export interface UpdateSummary {
  id: string;
  changed: string[];
}

export type AutomationOp =
  | { mode: "view"; id: string | null }
  | { mode: "create"; body: Record<string, unknown>; summary: CreateSummary }
  | { mode: "update"; id: string; body: Record<string, unknown>; summary: UpdateSummary }
  | { mode: "delete"; id: string };

export type ParseAutomationResult =
  | { ok: true; op: AutomationOp }
  | { ok: false; error: string };

export interface ResolvedPermissions {
  sandbox: string;
  approval: string;
  elevatedRisk: boolean;
  skippedAirgapped: boolean;
  advice: string;
}

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** Whether an `item/tool/call` names `codex_app.automation_update`. */
export function isAutomationTool(namespace: string | null | undefined, tool: string): boolean {
  return tool === AUTOMATION_TOOL && (namespace === null || namespace === undefined || namespace === AUTOMATION_NAMESPACE);
}

/** Builds a `DynamicToolCallResponse` object (`{success, contentItems}`). */
export function toolReply(success: boolean, text: string): { success: boolean; contentItems: { type: "inputText"; text: string }[] } {
  return {
    success,
    contentItems: [{ type: "inputText", text }],
  };
}

/** Whether a thread's `source` marks it as an unattended automation run (`ThreadSource::Feature("automation")`). */
export function isAutomationThreadSource(source: unknown): boolean {
  if (source === "automation") return true;
  if (!isObject(source)) return false;
  return source.feature === "automation" || (source.type === "feature" && source.value === "automation");
}

/**
 * Whether a thread's folder is a phone bridge's Ask folder (`<codex home>/ask/chat-<16 hex>`).
 * Only the bridge answers an automation_update there (it asks the phone for YES); a window must
 * neither apply nor card it (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §5).
 */
export function isPhoneBridgeThreadCwd(cwd: unknown): boolean {
  return typeof cwd === "string" && /(^|[\\/])ask[\\/]chat-[0-9a-f]{16}[\\/]?$/.test(cwd);
}

/** Validates an automation identifier (`[A-Za-z0-9_-]{1,128}`, not a route segment). */
export function validateAutomationId(id: string): string | null {
  if (!id || id.length > MAX_ID_LEN) return "automation id must be 1 to 128 characters";
  if (id === "runs" || id === "reports") return `automation id \`${id}\` is reserved`;
  if (!/^[A-Za-z0-9_-]+$/.test(id)) return "automation id may contain only ASCII letters, digits, '-' and '_'";
  return null;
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

/**
 * Checks RRULE syntax up front so invalid rules (including `BYDAY=MON`, #36225) fail with a clear
 * message naming the rule before any confirmation card is shown.
 */
export function validateRruleSyntax(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return "invalid RRULE ``: empty rule";
  if (trimmed.includes("\n") || trimmed.includes("\r")) {
    return `invalid RRULE \`${raw}\`: multi-line RRULE is not supported`;
  }
  const body =
    trimmed.startsWith("RRULE:") || trimmed.startsWith("rrule:")
      ? trimmed.slice(6).trim()
      : trimmed;
  if (!body) return `invalid RRULE \`${raw}\`: missing FREQ`;

  let freq: string | null = null;
  let hasCount = false;
  let hasUntil = false;
  let hasByDayOrdinal = false;
  let hasByMonthDay = false;
  const seenKeys = new Set<string>();

  for (const part of body.split(";")) {
    if (!part) return `invalid RRULE \`${raw}\`: empty rule part`;
    const eq = part.indexOf("=");
    if (eq <= 0 || eq === part.length - 1) return `invalid RRULE \`${raw}\`: malformed part \`${part}\``;
    const key = part.slice(0, eq).trim().toUpperCase();
    const val = part.slice(eq + 1).trim();
    if (!key || !val) return `invalid RRULE \`${raw}\`: malformed part \`${part}\``;
    if (seenKeys.has(key)) return `invalid RRULE \`${raw}\`: duplicate key \`${key}\``;
    seenKeys.add(key);

    if (key === "FREQ") {
      const upperVal = val.toUpperCase();
      if (!["MINUTELY", "HOURLY", "DAILY", "WEEKLY", "MONTHLY", "YEARLY"].includes(upperVal)) {
        return `invalid RRULE \`${raw}\`: unsupported FREQ \`${val}\``;
      }
      freq = upperVal;
    } else if (key === "INTERVAL") {
      if (!/^\d+$/.test(val)) return `invalid RRULE \`${raw}\`: invalid INTERVAL \`${val}\``;
      const n = Number(val);
      if (!Number.isInteger(n) || n < 1 || n > 0xffff_ffff) return `invalid RRULE \`${raw}\`: INTERVAL must be at least 1`;
    } else if (key === "COUNT") {
      if (!/^\d+$/.test(val)) return `invalid RRULE \`${raw}\`: invalid COUNT \`${val}\``;
      const n = Number(val);
      if (!Number.isInteger(n) || n < 1 || n > 0xffff_ffff) return `invalid RRULE \`${raw}\`: COUNT must be at least 1`;
      hasCount = true;
    } else if (key === "UNTIL") {
      if (!validateUntilValue(val)) return `invalid RRULE \`${raw}\`: invalid UNTIL \`${val}\``;
      hasUntil = true;
    } else if (key === "WKST") {
      if (!["MO", "TU", "WE", "TH", "FR", "SA", "SU"].includes(val.toUpperCase())) {
        return `invalid RRULE \`${raw}\`: WKST \`${val}\` must be MO,TU,WE,TH,FR,SA,SU`;
      }
    } else if (key === "BYDAY") {
      for (const rawItem of val.split(",")) {
        const item = rawItem.trim();
        if (item.length < 2 || !/^[\x20-\x7e]+$/.test(item)) {
          return `invalid RRULE \`${raw}\`: BYDAY \`${rawItem}\` must use two-letter RFC 5545 weekdays (MO,TU,WE,TH,FR,SA,SU)`;
        }
        const up = item.toUpperCase();
        const ord = up.slice(0, -2);
        const day = up.slice(-2);
        if (!["MO", "TU", "WE", "TH", "FR", "SA", "SU"].includes(day)) {
          return `invalid RRULE \`${raw}\`: BYDAY \`${rawItem}\` must use two-letter RFC 5545 weekdays (MO,TU,WE,TH,FR,SA,SU)`;
        }
        if (ord !== "") {
          if (!/^[+-]?\d+$/.test(ord)) {
            return `invalid RRULE \`${raw}\`: BYDAY \`${rawItem}\` must use two-letter RFC 5545 weekdays (MO,TU,WE,TH,FR,SA,SU)`;
          }
          const n = Number(ord);
          if (!Number.isInteger(n) || n === 0 || n < -53 || n > 53) {
            return `invalid RRULE \`${raw}\`: BYDAY ordinal \`${ord}\` out of range`;
          }
          hasByDayOrdinal = true;
        }
      }
    } else if (key === "BYSECOND" || key === "BYMINUTE") {
      for (const item of val.split(",")) {
        if (!/^\d+$/.test(item)) return `invalid RRULE \`${raw}\`: invalid \`${key}\` value \`${item}\``;
        const n = Number(item);
        if (!Number.isInteger(n) || n < 0 || n > 59) return `invalid RRULE \`${raw}\`: ${key} \`${item}\` out of range 0..=59`;
      }
    } else if (key === "BYHOUR") {
      for (const item of val.split(",")) {
        if (!/^\d+$/.test(item)) return `invalid RRULE \`${raw}\`: invalid BYHOUR value \`${item}\``;
        const n = Number(item);
        if (!Number.isInteger(n) || n < 0 || n > 23) return `invalid RRULE \`${raw}\`: BYHOUR \`${item}\` out of range 0..=23`;
      }
    } else if (key === "BYMONTH") {
      for (const item of val.split(",")) {
        if (!/^\d+$/.test(item)) return `invalid RRULE \`${raw}\`: invalid BYMONTH value \`${item}\``;
        const n = Number(item);
        if (!Number.isInteger(n) || n < 1 || n > 12) return `invalid RRULE \`${raw}\`: BYMONTH \`${item}\` out of range 1..=12`;
      }
    } else if (key === "BYMONTHDAY") {
      for (const item of val.split(",")) {
        if (!/^[+-]?\d+$/.test(item)) return `invalid RRULE \`${raw}\`: invalid BYMONTHDAY value \`${item}\``;
        const n = Number(item);
        if (!Number.isInteger(n) || n === 0 || n < -31 || n > 31) return `invalid RRULE \`${raw}\`: BYMONTHDAY \`${item}\` out of range`;
      }
      hasByMonthDay = true;
    } else if (key === "BYSETPOS") {
      for (const item of val.split(",")) {
        if (!/^[+-]?\d+$/.test(item)) return `invalid RRULE \`${raw}\`: invalid BYSETPOS value \`${item}\``;
        const n = Number(item);
        if (!Number.isInteger(n) || n === 0 || n < -366 || n > 366) return `invalid RRULE \`${raw}\`: BYSETPOS \`${item}\` out of range`;
      }
    } else {
      return `invalid RRULE \`${raw}\`: unknown part \`${key}\``;
    }
  }
  if (!freq) return `invalid RRULE \`${raw}\`: missing FREQ`;
  if (hasCount && hasUntil) return `invalid RRULE \`${raw}\`: COUNT and UNTIL must not both appear`;
  if (freq !== "MONTHLY" && freq !== "YEARLY" && hasByDayOrdinal) {
    return `invalid RRULE \`${raw}\`: BYDAY numeric ordinals are only valid with FREQ=MONTHLY or FREQ=YEARLY`;
  }
  if (freq === "WEEKLY" && hasByMonthDay) {
    return `invalid RRULE \`${raw}\`: BYMONTHDAY is not valid with FREQ=WEEKLY`;
  }
  return null;
}

function generatedIdForName(name: string): string {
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
  return `${slug}-000000`;
}

function checkHeartbeatFit(automationId: string, prompt: string): string | null {
  const envelope = `<heartbeat>\n  <automation_id>${automationId}</automation_id>\n  <current_time_iso>${HEARTBEAT_SAMPLE_TIME_ISO}</current_time_iso>\n  <instructions>\n${prompt}\n  </instructions>\n</heartbeat>\n`;
  const byteLen = utf8Encoder.encode(envelope).byteLength;
  const lineCount = envelope.slice(0, -1).split("\n").length;
  const cost = byteLen + lineCount * 6 + 64;
  if (cost > HEARTBEAT_ENVELOPE_LIMIT) {
    return `heartbeat envelope size ${cost} exceeds limit ${HEARTBEAT_ENVELOPE_LIMIT}`;
  }
  return null;
}

function normalizeStatus(raw: string): "ACTIVE" | "PAUSED" | null {
  const upper = raw.trim().toUpperCase();
  if (upper === "ACTIVE" || upper === "PAUSED") return upper;
  return null;
}

function normalizeEffort(raw: string): string | null {
  const trimmed = raw.trim();
  return ["none", "low", "medium", "high", "xhigh"].includes(trimmed) ? trimmed : null;
}

function normalizeRunIn(raw: string): "local" | "worktree" | null {
  const trimmed = raw.trim();
  return trimmed === "local" || trimmed === "worktree" ? trimmed : null;
}

function tomlCompatibleJson(value: unknown): boolean {
  if (value === null || value === undefined) return false;
  if (typeof value === "boolean" || typeof value === "string") return true;
  if (typeof value === "number") return Number.isFinite(value);
  if (Array.isArray(value)) return value.every(tomlCompatibleJson);
  if (isObject(value)) return Object.values(value).every(tomlCompatibleJson);
  return false;
}

const HIDDEN_OR_CONTROL = /[\p{Cc}\u061C\u180E\u200B-\u200F\u2028-\u202E\u2060-\u2069\uFEFF\u{E0000}-\u{E007F}]/u;

/**
 * `plain_folder` of `ragon-rs/web/src/automation_tool.rs`, on the string exactly as it is stored: the
 * server trims what it stores, Desktop keeps it (#3874), so a leading blank or padding is refused here.
 */
function plainFolder(raw: string): boolean {
  if (HIDDEN_OR_CONTROL.test(raw)) return false;
  const root = /^(?:\/|[A-Za-z]:[/\\])/.exec(raw);
  if (!root) return false;
  const rest = raw.slice(root[0].length);
  if (/^[/\\]/.test(rest)) return false;
  const parts = rest.split(/[/\\]/);
  return Array.from(raw).length <= 500 &&
    parts.some((part) => part.trim() !== "" && part.trim() !== ".") &&
    !parts.some((part) => part.trim() === ".." || part.startsWith("~"));
}

function parseCwds(object: Record<string, unknown>): { ok: true; cwds: string[] | null } | { ok: false; error: string } {
  if (object.cwds !== undefined && object.cwds !== null) {
    if (!Array.isArray(object.cwds)) return { ok: false, error: "cwds must be an array of directory strings" };
    const out: string[] = [];
    for (const item of object.cwds) {
      if (typeof item !== "string" || !item.trim()) return { ok: false, error: "cwds must contain non-empty directory strings" };
      if (!plainFolder(item)) return { ok: false, error: "cwds must contain plain absolute project folder paths" };
      out.push(item);
    }
    if (out.length > MAX_PROJECTS) return { ok: false, error: `at most ${MAX_PROJECTS} projects per automation` };
    return { ok: true, cwds: out };
  }
  if (object.cwd !== undefined && object.cwd !== null) {
    if (typeof object.cwd !== "string" || !object.cwd.trim()) return { ok: false, error: "cwd must be a non-empty directory string" };
    if (!plainFolder(object.cwd)) return { ok: false, error: "cwd must be a plain absolute project folder path" };
    return { ok: true, cwds: [object.cwd] };
  }
  return { ok: true, cwds: null };
}

function findForbiddenPermissionKey(value: unknown): string | null {
  if (Array.isArray(value)) {
    for (const item of value) {
      const nested = findForbiddenPermissionKey(item);
      if (nested) return nested;
    }
    return null;
  }
  if (isObject(value)) {
    for (const [key, child] of Object.entries(value)) {
      if (FORBIDDEN_PERMISSION_KEYS.has(key)) return key;
      const nested = findForbiddenPermissionKey(child);
      if (nested) return nested;
    }
  }
  return null;
}

function collectExtra(object: Record<string, unknown>): Record<string, unknown> {
  const extra: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(object)) {
    if (!KNOWN_ARG_KEYS.has(key) && !FORBIDDEN_PERMISSION_KEYS.has(key) && tomlCompatibleJson(value)) {
      extra[key] = value;
    }
  }
  return extra;
}

/**
 * Parses and validates an `automation_update` call's arguments.
 *
 * - `currentThread`: thread id the tool was called in (default `target_thread_id` for a new heartbeat).
 * - `defaultCwd`: default project folder for a standalone `cron` create when `cwds` is omitted.
 * - `runAutomationId`: when non-null (or `""` for an automation run whose own id is unknown to the window),
 *   enforces §5's self-only rule (an automation run may only update its own automation, never create or delete).
 */
export function parseAutomationCall(
  args: unknown,
  currentThread: string | null,
  defaultCwd: string | null,
  runAutomationId: string | null = null,
): ParseAutomationResult {
  if (!isObject(args)) {
    return { ok: false, error: "automation_update arguments must be a JSON object" };
  }
  const forbidden = findForbiddenPermissionKey(args);
  if (forbidden) {
    return { ok: false, error: `automation_update cannot change sandbox or approval permissions (\`${forbidden}\`)` };
  }
  const mode = args.mode;
  if (typeof mode !== "string") {
    return { ok: false, error: "automation_update requires `mode` (view, create, update, or delete)" };
  }

  if (mode === "view") {
    if (args.id === undefined || args.id === null || (typeof args.id === "string" && !args.id.trim())) {
      return { ok: true, op: { mode: "view", id: null } };
    }
    if (typeof args.id !== "string") return { ok: false, error: "id must be a string" };
    const id = args.id.trim();
    const idErr = validateAutomationId(id);
    if (idErr) return { ok: false, error: idErr };
    return { ok: true, op: { mode: "view", id } };
  }

  if (mode === "create") {
    if (runAutomationId !== null) {
      return { ok: false, error: "an automation run can update only its own automation, never create another" };
    }
    let customId: string | null = null;
    if (args.id !== undefined && args.id !== null) {
      if (typeof args.id !== "string") return { ok: false, error: "id must be a string" };
      if (args.id.trim()) {
        customId = args.id.trim();
        const idErr = validateAutomationId(customId);
        if (idErr) return { ok: false, error: idErr };
      }
    }
    const name = typeof args.name === "string" ? args.name.trim() : "";
    if (!name) return { ok: false, error: "create requires a non-empty `name`" };
    if (typeof args.prompt !== "string" || !args.prompt.trim()) {
      return { ok: false, error: "create requires a non-empty `prompt`" };
    }
    const prompt = args.prompt;
    const rrule = typeof args.rrule === "string" ? args.rrule.trim() : "";
    if (!rrule) return { ok: false, error: "create requires `rrule`" };
    if (rrule.split(/\r?\n/).some((line) => line.trim().startsWith("DTSTART"))) {
      return { ok: false, error: "create does not take DTSTART in `rrule`; supply the recurrence rule" };
    }
    const rruleErr = validateRruleSyntax(rrule);
    if (rruleErr) return { ok: false, error: rruleErr };

    let destination: string | null = null;
    if (args.destination !== undefined && args.destination !== null) {
      if (args.destination !== "thread" && args.destination !== "local") {
        return { ok: false, error: "invalid destination (expected local or chat)" };
      }
      destination = args.destination;
    }
    const rawTarget = args.targetThreadId ?? args.target_thread_id;
    const explicitTarget = typeof rawTarget === "string" && rawTarget.trim() ? rawTarget.trim() : null;

    let kind: "cron" | "heartbeat";
    if (args.kind === "cron" || args.kind === "heartbeat") {
      kind = args.kind;
    } else if (args.kind !== undefined && args.kind !== null) {
      return { ok: false, error: `kind must be cron or heartbeat, got \`${String(args.kind)}\`` };
    } else if (destination === "thread" || explicitTarget !== null) {
      kind = "heartbeat";
    } else {
      kind = "cron";
    }

    let status: "ACTIVE" | "PAUSED" = "ACTIVE";
    if (args.status !== undefined && args.status !== null) {
      if (typeof args.status !== "string") return { ok: false, error: "status must be ACTIVE or PAUSED" };
      const normalized = normalizeStatus(args.status);
      if (!normalized) return { ok: false, error: `status must be ACTIVE or PAUSED, got \`${args.status}\`` };
      status = normalized;
    }

    const parsedCwds = parseCwds(args);
    if (!parsedCwds.ok) return parsedCwds;
    const fallback = kind === "cron" && defaultCwd?.trim() ? defaultCwd : null;
    if (parsedCwds.cwds === null && fallback !== null && !plainFolder(fallback)) {
      return { ok: false, error: "default cwd must be a plain absolute project folder path" };
    }
    const cwds = parsedCwds.cwds ?? (fallback === null ? [] : [fallback]);

    let model: string | null = null;
    if (args.model !== undefined && args.model !== null) {
      if (typeof args.model !== "string") return { ok: false, error: "model must be a string" };
      if (args.model.trim()) model = args.model.trim();
    }

    let reasoningEffort: string | null = null;
    const rawEffort = args.reasoningEffort ?? args.reasoning_effort;
    if (rawEffort !== undefined && rawEffort !== null) {
      if (typeof rawEffort !== "string") return { ok: false, error: "reasoningEffort must be a string" };
      const normalized = normalizeEffort(rawEffort);
      if (!normalized) return { ok: false, error: `reasoningEffort must be one of none, low, medium, high, xhigh; got \`${rawEffort}\`` };
      reasoningEffort = normalized;
    }

    let targetThreadId: string | null = explicitTarget;
    if (kind === "heartbeat") {
      if (destination !== null && destination !== "thread") {
        return { ok: false, error: `invalid heartbeat destination \`${destination}\`` };
      }
      targetThreadId = explicitTarget ?? (currentThread?.trim() ? currentThread.trim() : null);
      if (!targetThreadId) return { ok: false, error: "heartbeat automation requires `targetThreadId`" };
      const effectiveId = customId ?? generatedIdForName(name);
      const hbErr = checkHeartbeatFit(effectiveId, prompt);
      if (hbErr) return { ok: false, error: hbErr };
    } else if (Array.from(prompt).length > MAX_STANDALONE_PROMPT_CHARS) {
      return { ok: false, error: `standalone prompt exceeds ${MAX_STANDALONE_PROMPT_CHARS} characters` };
    }

    let runIn: "local" | "worktree" | null = null;
    const rawRunIn = args.executionEnvironment ?? args.execution_environment;
    if (rawRunIn !== undefined && rawRunIn !== null) {
      if (typeof rawRunIn !== "string") return { ok: false, error: "executionEnvironment must be local or worktree" };
      runIn = normalizeRunIn(rawRunIn);
      if (!runIn) return { ok: false, error: `executionEnvironment must be local or worktree, got \`${rawRunIn}\`` };
    }

    const extra = collectExtra(args);
    if (runIn) extra.execution_environment = runIn;

    const body: Record<string, unknown> = {
      id: customId,
      kind,
      name,
      prompt,
      status,
      rrule,
      cwds,
      model,
      reasoning_effort: reasoningEffort,
      target_thread_id: targetThreadId,
      destination,
    };
    if (Object.keys(extra).length > 0) body.extra = extra;
    if (runIn) body.sidecar = { run_in: runIn };

    return {
      ok: true,
      op: {
        mode: "create",
        body,
        summary: {
          name,
          kind,
          status,
          rrule,
          prompt,
          cwds,
          runIn,
          model,
          reasoningEffort,
        },
      },
    };
  }

  if (mode === "update") {
    const id = typeof args.id === "string" ? args.id.trim() : "";
    if (!id) return { ok: false, error: "update requires `id`" };
    const idErr = validateAutomationId(id);
    if (idErr) return { ok: false, error: idErr };
    if (runAutomationId !== null && runAutomationId !== id) {
      return {
        ok: false,
        error: runAutomationId
          ? `an automation run can update only its own automation (\`${runAutomationId}\`), not \`${id}\``
          : "an automation run can update only its own automation",
      };
    }

    const patch: Record<string, unknown> = {};
    const changed: string[] = [];
    let patchKind: "cron" | "heartbeat" | null = null;
    let patchPrompt: string | null = null;
    let patchDest: "thread" | "local" | null = null;

    if (args.kind !== undefined && args.kind !== null) {
      if (args.kind !== "cron" && args.kind !== "heartbeat") return { ok: false, error: "kind must be cron or heartbeat" };
      patchKind = args.kind;
      patch.kind = args.kind;
      changed.push(`kind=${args.kind}`);
    }
    if (args.name !== undefined && args.name !== null) {
      if (typeof args.name !== "string" || !args.name.trim()) return { ok: false, error: "name must be a non-empty string" };
      patch.name = args.name.trim();
      changed.push(`name="${args.name.trim()}"`);
    }
    if (args.prompt !== undefined && args.prompt !== null) {
      if (typeof args.prompt !== "string" || !args.prompt.trim()) return { ok: false, error: "prompt must be a non-empty string" };
      if (Array.from(args.prompt).length > MAX_STANDALONE_PROMPT_CHARS) {
        return { ok: false, error: `prompt exceeds ${MAX_STANDALONE_PROMPT_CHARS} characters` };
      }
      patchPrompt = args.prompt;
      patch.prompt = args.prompt;
      changed.push("prompt");
    }
    if (args.status !== undefined && args.status !== null) {
      if (typeof args.status !== "string") return { ok: false, error: "status must be ACTIVE or PAUSED" };
      const normalized = normalizeStatus(args.status);
      if (!normalized) return { ok: false, error: `status must be ACTIVE or PAUSED, got \`${args.status}\`` };
      patch.status = normalized;
      changed.push(`status=${normalized}`);
    }
    if (args.rrule !== undefined && args.rrule !== null) {
      if (typeof args.rrule !== "string" || !args.rrule.trim()) return { ok: false, error: "rrule must be a non-empty string" };
      const rrule = args.rrule.trim();
      const rruleErr = validateRruleSyntax(rrule);
      if (rruleErr) return { ok: false, error: rruleErr };
      patch.rrule = rrule;
      changed.push(`rrule=${rrule}`);
    }
    const parsedCwds = parseCwds(args);
    if (!parsedCwds.ok) return parsedCwds;
    if (parsedCwds.cwds !== null) {
      patch.cwds = parsedCwds.cwds;
      changed.push(`cwds (${parsedCwds.cwds.length})`);
    }
    if (args.model !== undefined && args.model !== null) {
      if (typeof args.model !== "string" || !args.model.trim()) return { ok: false, error: "model must be a non-empty string" };
      patch.model = args.model.trim();
      changed.push(`model=${args.model.trim()}`);
    }
    const rawEffort = args.reasoningEffort ?? args.reasoning_effort;
    if (rawEffort !== undefined && rawEffort !== null) {
      if (typeof rawEffort !== "string") return { ok: false, error: "reasoningEffort must be a string" };
      const normalized = normalizeEffort(rawEffort);
      if (!normalized) return { ok: false, error: `reasoningEffort must be one of none, low, medium, high, xhigh; got \`${rawEffort}\`` };
      patch.reasoning_effort = normalized;
      changed.push(`reasoning_effort=${normalized}`);
    }
    const rawTarget = args.targetThreadId ?? args.target_thread_id;
    if (rawTarget !== undefined && rawTarget !== null) {
      if (typeof rawTarget !== "string" || !rawTarget.trim()) return { ok: false, error: "targetThreadId must be a non-empty string" };
      patch.target_thread_id = rawTarget.trim();
      changed.push("target_thread_id");
    }
    if (args.destination !== undefined && args.destination !== null) {
      if (args.destination !== "thread" && args.destination !== "local") return { ok: false, error: "invalid destination (expected local or chat)" };
      patchDest = args.destination;
      patch.destination = args.destination;
      changed.push(`destination=${args.destination}`);
    }
    if (patchKind === "heartbeat" && patchDest !== null && patchDest !== "thread") {
      return { ok: false, error: `invalid heartbeat destination \`${patchDest}\`` };
    }
    if (patchKind === "heartbeat" && patchPrompt !== null) {
      const hbErr = checkHeartbeatFit(id, patchPrompt);
      if (hbErr) return { ok: false, error: hbErr };
    }
    let runIn: "local" | "worktree" | null = null;
    const rawRunIn = args.executionEnvironment ?? args.execution_environment;
    if (rawRunIn !== undefined && rawRunIn !== null) {
      if (typeof rawRunIn !== "string") return { ok: false, error: "executionEnvironment must be local or worktree" };
      runIn = normalizeRunIn(rawRunIn);
      if (!runIn) return { ok: false, error: `executionEnvironment must be local or worktree, got \`${rawRunIn}\`` };
    }
    const extra = collectExtra(args);
    if (runIn) {
      extra.execution_environment = runIn;
      changed.push(`execution_environment=${runIn}`);
    }
    if (Object.keys(extra).length > 0) {
      for (const key of Object.keys(extra)) {
        if (key !== "execution_environment") changed.push(key);
      }
      patch.extra = extra;
    }
    if (runIn) patch.sidecar = { run_in: runIn };

    return { ok: true, op: { mode: "update", id, body: patch, summary: { id, changed } } };
  }

  if (mode === "delete") {
    if (runAutomationId !== null) {
      return { ok: false, error: "an automation run cannot delete an automation" };
    }
    const id = typeof args.id === "string" ? args.id.trim() : "";
    if (!id) return { ok: false, error: "delete requires `id`" };
    const idErr = validateAutomationId(id);
    if (idErr) return { ok: false, error: idErr };
    return { ok: true, op: { mode: "delete", id } };
  }

  return { ok: false, error: `unknown automation_update mode \`${mode}\`; expected view, create, update, or delete` };
}

/** Formats `GET /api/automations`'s response for a `view` call. */
export function formatViewResponse(listBody: unknown, filterId: string | null): { ok: true; text: string } | { ok: false; error: string } {
  if (!isObject(listBody) || !Array.isArray(listBody.automations)) {
    return { ok: false, error: "ragon web returned no automations list" };
  }
  if (filterId !== null) {
    const found = listBody.automations.find((entry) => isObject(entry) && entry.id === filterId);
    if (!found) return { ok: false, error: `not found: ${filterId}` };
    // Off Linux the app says that nothing runs the list; the one automation says it too.
    const why = typeof listBody.not_run_here === "string" ? { not_run_here: listBody.not_run_here } : {};
    return { ok: true, text: JSON.stringify({ ...found, ...why }, null, 2) };
  }
  return { ok: true, text: JSON.stringify(listBody, null, 2) };
}

/** The HTTP request to `/api/automations` for a `create`, `update`, or `delete` operation. */
export function mutationRequest(op: AutomationOp): { method: "POST" | "PATCH" | "DELETE"; path: string; body?: unknown } | null {
  switch (op.mode) {
    case "view":
      return null;
    case "create":
      return { method: "POST", path: "/api/automations", body: op.body };
    case "update":
      return { method: "PATCH", path: `/api/automations/${encodeURIComponent(op.id)}`, body: op.body };
    case "delete":
      return { method: "DELETE", path: `/api/automations/${encodeURIComponent(op.id)}` };
  }
}

/**
 * Resolves the permissions an unattended run will inherit from the user's configuration and
 * requirements (AUTOMATIONS §4.4 step 5, §5), plus upstream's safety advice for the create card.
 */
export function resolvedAutomationPermissions(
  config: Record<string, unknown> | null | undefined,
  requirements: { allowedApprovalPolicies?: readonly string[] | null; allowedSandboxModes?: readonly string[] | null } | null | undefined,
  airgappedOn: boolean,
): ResolvedPermissions {
  let sandbox = typeof config?.sandbox_mode === "string" && config.sandbox_mode ? config.sandbox_mode : "workspace-write";
  const allowedSandboxes = requirements?.allowedSandboxModes ?? null;
  if (Array.isArray(allowedSandboxes) && allowedSandboxes.length > 0 && !allowedSandboxes.includes(sandbox)) {
    sandbox = allowedSandboxes[0];
  }

  const allowedApprovals = requirements?.allowedApprovalPolicies ?? null;
  const neverAllowed = !Array.isArray(allowedApprovals) || allowedApprovals.includes("never");
  let approval: string;
  if (neverAllowed) {
    approval = "never";
  } else {
    const configured = typeof config?.approval_policy === "string" && config.approval_policy ? config.approval_policy : "on-request";
    approval = Array.isArray(allowedApprovals) && allowedApprovals.length > 0 && !allowedApprovals.includes(configured)
      ? allowedApprovals[0]
      : configured;
  }

  const elevatedRisk = sandbox === "danger-full-access";
  const skippedAirgapped = airgappedOn && elevatedRisk;
  const advice = elevatedRisk
    ? "Elevated risk: unattended runs inherit full access (`danger-full-access`). Upstream recommends `workspace-write` and `rules/` allow-lists for scheduled tasks; prompts and tools cannot change permissions."
    : "Unattended runs inherit your default permissions; prompts and tools cannot change them (use `workspace-write` and `rules/` allow-lists).";

  return { sandbox, approval, elevatedRisk, skippedAirgapped, advice };
}
