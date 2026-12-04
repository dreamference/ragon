// Parsing, validation, permission resolution and request formatting for the
// `codex_app.automation_update` dynamic tool (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §1.3, §3.3, §5, §6.3).
// Pure: no DOM, no network.

export const AUTOMATION_NAMESPACE = "codex_app";
export const AUTOMATION_TOOL = "automation_update";

const MAX_ID_LEN = 128;
const MAX_STANDALONE_PROMPT_CHARS = 32_000;
const HEARTBEAT_ENVELOPE_LIMIT = 3_600;
const MAX_PROJECTS = 10;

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

/** Validates an automation identifier (`[A-Za-z0-9_-]{1,128}`, not a route segment). */
export function validateAutomationId(id: string): string | null {
  if (!id || id.length > MAX_ID_LEN) return "automation id must be 1 to 128 characters";
  if (id === "runs" || id === "reports") return `automation id \`${id}\` is reserved`;
  if (!/^[A-Za-z0-9_-]+$/.test(id)) return "automation id may contain only ASCII letters, digits, '-' and '_'";
  return null;
}

/**
 * Checks RRULE syntax up front so invalid rules (including `BYDAY=MON`, #36225) fail with a clear
 * message naming the rule before any confirmation card is shown.
 */
export function validateRruleSyntax(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return "invalid RRULE ``: empty rule";
  const lines = trimmed.split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
  let ruleLine: string;
  if (lines.length === 1) ruleLine = lines[0];
  else if (lines.length === 2 && lines[0].startsWith("DTSTART")) ruleLine = lines[1];
  else return `invalid RRULE \`${raw}\`: expected RRULE or DTSTART followed by RRULE`;

  const body = ruleLine.startsWith("RRULE:") ? ruleLine.slice(6) : ruleLine;
  if (!body) return `invalid RRULE \`${raw}\`: missing FREQ`;

  let sawFreq = false;
  for (const part of body.split(";")) {
    if (!part) return `invalid RRULE \`${raw}\`: empty rule part`;
    const eq = part.indexOf("=");
    if (eq <= 0 || eq === part.length - 1) return `invalid RRULE \`${raw}\`: malformed part \`${part}\``;
    const key = part.slice(0, eq);
    const val = part.slice(eq + 1);
    if (key === "FREQ") {
      if (!["MINUTELY", "HOURLY", "DAILY", "WEEKLY", "MONTHLY", "YEARLY"].includes(val)) {
        return `invalid RRULE \`${raw}\`: unsupported FREQ \`${val}\``;
      }
      sawFreq = true;
    } else if (key === "INTERVAL" || key === "COUNT") {
      const n = Number(val);
      if (!Number.isInteger(n) || n < 1) return `invalid RRULE \`${raw}\`: ${key} must be at least 1`;
    } else if (key === "UNTIL") {
      if (val.length < 8) return `invalid RRULE \`${raw}\`: invalid UNTIL \`${val}\``;
    } else if (key === "WKST") {
      if (!["MO", "TU", "WE", "TH", "FR", "SA", "SU"].includes(val)) {
        return `invalid RRULE \`${raw}\`: WKST \`${val}\` must be MO,TU,WE,TH,FR,SA,SU`;
      }
    } else if (key === "BYDAY") {
      for (const item of val.split(",")) {
        if (item.length < 2) {
          return `invalid RRULE \`${raw}\`: BYDAY \`${item}\` must use two-letter RFC 5545 weekdays (MO,TU,WE,TH,FR,SA,SU)`;
        }
        const ord = item.slice(0, -2);
        const day = item.slice(-2);
        if (!["MO", "TU", "WE", "TH", "FR", "SA", "SU"].includes(day)) {
          return `invalid RRULE \`${raw}\`: BYDAY \`${item}\` must use two-letter RFC 5545 weekdays (MO,TU,WE,TH,FR,SA,SU)`;
        }
        if (ord !== "") {
          const n = Number(ord);
          if (!Number.isInteger(n) || n === 0 || n < -53 || n > 53) {
            return `invalid RRULE \`${raw}\`: BYDAY ordinal \`${ord}\` out of range`;
          }
        }
      }
    } else if (["BYHOUR", "BYMINUTE", "BYSECOND", "BYMONTH", "BYMONTHDAY", "BYSETPOS"].includes(key)) {
      for (const item of val.split(",")) {
        if (!/^-?\d+$/.test(item)) return `invalid RRULE \`${raw}\`: invalid \`${key}\` value \`${item}\``;
      }
    } else {
      return `invalid RRULE \`${raw}\`: unknown part \`${key}\``;
    }
  }
  return sawFreq ? null : `invalid RRULE \`${raw}\`: missing FREQ`;
}

function checkHeartbeatFit(idHint: string, prompt: string): string | null {
  const idLen = idHint ? Array.from(idHint).length : 32;
  const overhead =
    "<heartbeat>\n<automation_id></automation_id>\n<current_time_iso></current_time_iso>\n<instructions>\n\n</instructions>\n</heartbeat>".length +
    idLen +
    35;
  const lines = prompt === "" ? 0 : prompt.split("\n").length;
  if (overhead + Array.from(prompt).length + lines > HEARTBEAT_ENVELOPE_LIMIT) {
    return `heartbeat prompt exceeds the ${HEARTBEAT_ENVELOPE_LIMIT}-character envelope limit`;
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

function parseCwds(object: Record<string, unknown>): { ok: true; cwds: string[] | null } | { ok: false; error: string } {
  if (object.cwds !== undefined && object.cwds !== null) {
    if (!Array.isArray(object.cwds)) return { ok: false, error: "cwds must be an array of directory strings" };
    const out: string[] = [];
    for (const item of object.cwds) {
      if (typeof item !== "string" || !item.trim()) return { ok: false, error: "cwds must contain non-empty directory strings" };
      out.push(item.trim());
    }
    if (out.length > MAX_PROJECTS) return { ok: false, error: `at most ${MAX_PROJECTS} projects per automation` };
    return { ok: true, cwds: out };
  }
  if (object.cwd !== undefined && object.cwd !== null) {
    if (typeof object.cwd !== "string" || !object.cwd.trim()) return { ok: false, error: "cwd must be a non-empty directory string" };
    return { ok: true, cwds: [object.cwd.trim()] };
  }
  return { ok: true, cwds: null };
}

function collectExtra(object: Record<string, unknown>): Record<string, unknown> {
  const extra: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(object)) {
    if (!KNOWN_ARG_KEYS.has(key) && tomlCompatibleJson(value)) {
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
  for (const key of Object.keys(args)) {
    if (FORBIDDEN_PERMISSION_KEYS.has(key)) {
      return { ok: false, error: `automation_update cannot change sandbox or approval permissions (\`${key}\`)` };
    }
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
    const cwds = parsedCwds.cwds ?? (kind === "cron" && defaultCwd?.trim() ? [defaultCwd.trim()] : []);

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
      targetThreadId = explicitTarget ?? (currentThread?.trim() ? currentThread.trim() : null);
      if (!targetThreadId) return { ok: false, error: "heartbeat automation requires `targetThreadId`" };
      const hbErr = checkHeartbeatFit(customId ?? "", prompt);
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

    if (args.kind !== undefined && args.kind !== null) {
      if (args.kind !== "cron" && args.kind !== "heartbeat") return { ok: false, error: "kind must be cron or heartbeat" };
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
      patch.destination = args.destination;
      changed.push(`destination=${args.destination}`);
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
    return { ok: true, text: JSON.stringify(found, null, 2) };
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
