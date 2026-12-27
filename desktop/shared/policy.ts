// What the Ragon UI may say to `ragon app-server`, enforced in the desktop app's main process and the editor extension's host
// (specs/DREAMFERENCE_RAGON_ASK.md §2.3, §3.2): a port of `ragon-rs/web/src/policy.rs`, reading
// the same `policy.json` and held to the same conformance cases (`ragon-rs/web/vectors/`), so the
// browser's host and the app's cannot drift.
//
// Everything the window sends passes `vetOutgoing`: a request outside the allow-list, a
// notification it may not send, or an answer to a server request that is not waiting is refused;
// a thread opener loses the fields that would replace Ragon's prompt, provider or policy, and a
// named prompt becomes `baseInstructions` here, never from the page's own text. An Ask thread
// (§3.1) also gets a fresh scratch folder as its `cwd` and a sandbox rooted there, whatever folder
// the page asked for. Plugins are allowed while `/airgapped` is off; at a configured `on` what
// fetches one is refused (`airgappedRefusedRequests`), an import loses its plugin items and every
// thread opener gets `airgappedThreadConfig`, so it starts without plugins
// (specs/DREAMFERENCE_RAGON_AIRGAPPED.md §14.12). The composer's `!` command
// (`thread/shellCommand`, run in the user's shell with no sandbox) is refused the same way, judged
// by the level of the thread it names (`airgapThread`; §14.13). No Electron here, so this tests on its own.

// Compiled in, as the Rust crate compiles it in: a running app cannot be pointed at a weaker file.
import policyFile from "../../ragon-rs/web/policy.json";

type JsonObject = Record<string, unknown>;

/** Where the policy gets what the page may only name: a prompt's composed text, and a new scratch folder for an Ask thread. */
export interface PromptSource {
  /** The system prompt a session under `name` receives, exactly as `ragon prompt show <name> --composed` prints it. */
  composed(name: string): string;
  /** Creates a new, empty scratch folder for one Ask thread and returns its path. */
  newScratchFolder(prefix?: string): string;
  /** The scratch folder of an existing Ask thread, or null for any other thread. */
  scratchFolderOf(threadId: string): string | null;
  /**
   * Whether the air-gap level is `on`, as the launcher resolves it: for the thread `threadId` names,
   * or the configured level (`ragon airgapped`, no thread) for null. Installing is not one thread's
   * act and a thread being opened has no level yet, so both ask with null; a `!` command asks for its
   * thread. An implementation that cannot tell answers true.
   */
  airgappedOn(threadId: string | null): boolean;
  /** Whether `cwd` is an existing checkout recorded in `$CODEX_HOME/chat-repos/index.json` under `$CODEX_HOME/chat-repos/`: `readOnly` when recorded, `null` otherwise. */
  repoCheckout(cwd: string): boolean | null;
  /** The recorded checkout `cwd` when `threadId` is in `app_threads` of a checkout in `$CODEX_HOME/chat-repos/index.json`, or `null` otherwise. */
  repoThreadCwd(threadId: string): string | null;
  /** Whether `threadId` is a repository thread whose checkout is currently granted Full Access. */
  repoThreadFullAccess(threadId: string): boolean;
  /** Whether the caller is a paired phone bridge device or bridge session rather than the owner's browser session or desktop app. */
  isBridge(): boolean;
  /** Whether the caller is a messenger group's answers-only link (`policy.json` `answersOnly`): held to that profile whatever it sends. Without it, or when it cannot tell, the answer is no. */
  isAnswersOnly?(): boolean;
  ownsAnswersThread?(threadId: string): boolean;
  /**
   * Whether `cwd` is a folder a Work thread may work in: an existing directory, named by an absolute
   * path, outside the Ask folders' root. A fork of an Ask thread may move there (a project's primary
   * folder, DESKTOP §16 B33). Without it, or when it cannot tell, the answer is no.
   */
  workFolder?(cwd: string): boolean;
  /**
   * The `PATH` a thread working in `cwd` gets for its shell commands when `cwd` is a desk folder
   * (DESK_WORK §4.2, §6.1): the desk environment's directories ahead of the inherited `PATH`; `view`
   * is the window's per-folder choice. null for a code project, and when it cannot tell.
   */
  deskShellPath?(cwd: string, view: "files" | "code" | null): string | null;
  /**
   * Whether the desktop app may switch browser use on for one thread: the user's own settings have
   * it off, the launcher declared its server switched off (so no managed requirement forbids it),
   * and the host says so. Without it, or in `ragon web`, the answer is no.
   */
  browserSwitchable?(): boolean;
  /**
   * The workspace sandbox the policy writes on a repository thread's `turn/start` without Full
   * Access, as the thread would get it from `sandbox: "workspace-write"`: the user's
   * `[sandbox_workspace_write]`, with no network while the thread's air gap is on. Without it, or
   * when it cannot tell, no network and no extra roots.
   */
  workspaceSandbox?(threadId: string): WorkspaceSandbox;
  /** Whether `in_app_local_automation` is enabled by requirements (`[features] in_app_local_automation = false` turns it off). */
  automationsEnabled?(): boolean;
}

/** What a `workspaceWrite` sandbox policy holds beside its type (the app-server's `SandboxPolicy`). */
export interface WorkspaceSandbox {
  networkAccess: boolean;
  writableRoots: string[];
  excludeTmpdirEnvVar: boolean;
  excludeSlashTmp: boolean;
}

const NO_WORKSPACE_EXTRAS: WorkspaceSandbox = { networkAccess: false, writableRoots: [], excludeTmpdirEnvVar: false, excludeSlashTmp: false };

/**
 * The `sandboxPolicy` for a turn: `readOnly` in a read-only checkout, else `workspaceWrite`. The
 * read-only sandbox takes the same network setting, as the launcher gives it (patch 0031).
 */
function turnSandboxPolicy(workspace: WorkspaceSandbox, readOnly: boolean): JsonObject {
  if (readOnly) return { type: "readOnly", networkAccess: workspace.networkAccess };
  return {
    type: "workspaceWrite",
    writableRoots: [...workspace.writableRoots],
    networkAccess: workspace.networkAccess,
    excludeTmpdirEnvVar: workspace.excludeTmpdirEnvVar,
    excludeSlashTmp: workspace.excludeSlashTmp,
  };
}

/** The rules of `policy.json`. */
export interface Policy {
  allowedRequests: ReadonlySet<string>;
  /** The requests a phone bridge may send: opening, reading and naming threads and their turns. */
  bridgeAllowedRequests: ReadonlySet<string>;
  allowedNotifications: ReadonlySet<string>;
  threadOpeners: ReadonlySet<string>;
  droppedThreadFields: readonly string[];
  promptField: string;
  promptOpeners: ReadonlySet<string>;
  namedPrompts: ReadonlySet<string>;
  scratchPrompts: ReadonlySet<string>;
  repoPrompts: ReadonlySet<string>;
  repoThreadParams: Readonly<JsonObject>;
  repoReadOnlyThreadParams: Readonly<JsonObject>;
  pinnedTurnFields: readonly string[];
  scratchFields: readonly string[];
  scratchSandbox: string;
  /** The request that forks a thread: an Ask thread's fork may leave its folder for a Work folder. */
  forkRequest: string;
  importRequest: string;
  refusedImportItems: ReadonlySet<string>;
  /** Requests refused at `on`: they fetch a plugin or a marketplace outside the sandbox, or run a `!` command with no sandbox. */
  airgappedRefusedRequests: ReadonlySet<string>;
  /** Why a request is refused at `on`, for those with a reason of their own. */
  airgappedRefusalReasons: ReadonlyMap<string, string>;
  /** Import items dropped at `on`, beside `refusedImportItems`. */
  airgappedRefusedImportItems: ReadonlySet<string>;
  /** The `config` overrides a thread opener gets at `on`: no plugins. */
  airgappedThreadConfig: Readonly<JsonObject>;
  /** The `config` a thread of a named prompt gets, started or resumed (a phone's: no image search). */
  promptThreadConfig: ReadonlyMap<string, Readonly<JsonObject>>;
  /** The `thread/start` field naming the window's own tools (the terminal's output, the preview's console); the policy writes their definitions as `dynamicTools`. */
  windowToolsField: string;
  bridgeWindowTools: ReadonlySet<string>;
  /** The thread-opening field with which the desktop app asks for browser use for the thread. */
  browserField: string;
  /** The `config` a thread gets when the host allows the switch and the field is `true`. */
  browserThreadConfig: Readonly<JsonObject>;
  windowTools: ReadonlyMap<string, unknown>;
  /** The desktop window's account messages to its main process (`desktopAccount`), each with the fields it carries and their kinds. */
  desktopAccount: ReadonlyMap<string, ReadonlyMap<string, AccountField>>;
  /** Admin mode's action catalogue (`adminActions`), checked as policy.rs and the runner check it. */
  adminActions: AdminCatalogue;
  /** The profile of a messenger group's answers-only link (GR-9). */
  answersOnly: AnswersOnly;
}

/** The answers-only profile (`answersOnly`): what a stranger's tag in a messenger group may start. */
export interface AnswersOnly {
  allowedRequests: ReadonlySet<string>;
  /** The prompt its threads run. */
  prompt: string;
  /** The prefix of its threads' own Ask folders. */
  folder: string;
  inputTypes: ReadonlySet<string>;
  threadParams: JsonObject;
  threadConfig: JsonObject;
  searchTool: JsonObject;
}

function answersOnlyProfile(value: unknown): AnswersOnly {
  if (!isObject(value)) throw new Error("policy.json: `answersOnly` must be an object");
  const object = (key: string): JsonObject => {
    const item = value[key];
    if (!isObject(item)) throw new Error(`policy.json: \`answersOnly.${key}\` must be an object`);
    return item;
  };
  return {
    allowedRequests: new Set(strings(value, "allowedRequests")),
    prompt: string(value, "prompt"),
    folder: string(value, "folder"),
    inputTypes: new Set(strings(value, "inputTypes")),
    threadParams: object("threadParams"),
    threadConfig: object("threadConfig"),
    searchTool: object("searchTool"),
  };
}

/** What one field of an account message may hold: one of the listed values, short text, or a secret. */
export type AccountField = { kind: "oneOf"; values: ReadonlySet<string> } | { kind: "text" } | { kind: "secret" };

/** The longest user name and password an account message carries (policy.json `desktopAccount`). */
export const ACCOUNT_TEXT_MAX = 256;
export const ACCOUNT_SECRET_MAX = 1024;

function accountMessages(value: unknown): Map<string, Map<string, AccountField>> {
  if (!isObject(value) || !isObject(value.messages)) throw new Error("policy.json: `desktopAccount` must name its messages");
  return new Map(Object.entries(value.messages).map(([type, fields]) => {
    if (!isObject(fields)) throw new Error(`policy.json: the account message \`${type}\` must be an object of fields`);
    return [type, new Map(Object.entries(fields).map(([field, kind]): [string, AccountField] => {
      if (field === "type") throw new Error(`policy.json: the account message \`${type}\` cannot name \`type\` as a field`);
      if (kind === "text" || kind === "secret") return [field, { kind }];
      if (Array.isArray(kind) && kind.length > 0 && kind.every((item) => typeof item === "string")) return [field, { kind: "oneOf", values: new Set(kind as string[]) }];
      throw new Error(`policy.json: the field \`${field}\` of \`${type}\` must be text, secret or a list of values`);
    }))];
  }));
}

const isObject = (value: unknown): value is JsonObject => typeof value === "object" && value !== null && !Array.isArray(value);

function strings(value: JsonObject, key: string): string[] {
  const list = value[key];
  if (!Array.isArray(list)) throw new Error(`policy.json: \`${key}\` must be a list`);
  return list.map((item) => {
    if (typeof item !== "string") throw new Error(`policy.json: \`${key}\` holds a non-string`);
    return item;
  });
}

function string(value: JsonObject, key: string): string {
  const item = value[key];
  if (typeof item !== "string") throw new Error(`policy.json: \`${key}\` must be a string`);
  return item;
}

function reasons(value: JsonObject, key: string): Map<string, string> {
  const table = value[key];
  if (!isObject(table)) throw new Error(`policy.json: \`${key}\` must be an object`);
  return new Map(Object.entries(table).map(([method, reason]) => {
    if (typeof reason !== "string") throw new Error(`policy.json: the reason \`${method}\` is refused at on must be a string`);
    return [method, reason];
  }));
}

function validWindowToolSpec(name: string, spec: unknown): boolean {
  if (!isObject(spec)) return false;
  if (spec.type === "namespace") {
    if (typeof spec.name !== "string" || spec.name.length === 0 || !Array.isArray(spec.tools) || spec.tools.length !== 1) return false;
    const inner = spec.tools[0];
    return isObject(inner) && inner.type === "function" && inner.name === name;
  }
  if (spec.type === undefined || spec.type === "function") return spec.name === name;
  return false;
}

function appendDynamicTool(tools: unknown[], spec: unknown): void {
  if (isObject(spec) && spec.type === "namespace" && typeof spec.name === "string" && Array.isArray(spec.tools)) {
    const existing = tools.find((entry): entry is JsonObject => isObject(entry) && entry.type === "namespace" && entry.name === spec.name && Array.isArray(entry.tools));
    if (existing) {
      existing.tools = [...(existing.tools as unknown[]), ...spec.tools];
      return;
    }
    tools.push({ ...spec, tools: [...spec.tools] });
    return;
  }
  tools.push(spec);
}

/** Parses a policy file's contents, with the checks the Rust crate makes. */
export function parsePolicy(value: unknown): Policy {
  if (!isObject(value)) throw new Error("policy.json: not an object");
  const policy: Policy = {
    allowedRequests: new Set(strings(value, "allowedRequests")),
    bridgeAllowedRequests: new Set(strings(value, "bridgeAllowedRequests")),
    allowedNotifications: new Set(strings(value, "allowedNotifications")),
    threadOpeners: new Set(strings(value, "threadOpeners")),
    droppedThreadFields: strings(value, "droppedThreadFields"),
    promptField: string(value, "promptField"),
    promptOpeners: new Set(strings(value, "promptOpeners")),
    namedPrompts: new Set(strings(value, "namedPrompts")),
    scratchPrompts: new Set(strings(value, "scratchPrompts")),
    repoPrompts: new Set(strings(value, "repoPrompts")),
    repoThreadParams: isObject(value.repoThreadParams) ? value.repoThreadParams : (() => { throw new Error("policy.json: `repoThreadParams` must be an object"); })(),
    repoReadOnlyThreadParams: isObject(value.repoReadOnlyThreadParams) ? value.repoReadOnlyThreadParams : (() => { throw new Error("policy.json: `repoReadOnlyThreadParams` must be an object"); })(),
    pinnedTurnFields: strings(value, "pinnedTurnFields"),
    scratchFields: strings(value, "scratchFields"),
    scratchSandbox: string(value, "scratchSandbox"),
    forkRequest: string(value, "forkRequest"),
    importRequest: string(value, "importRequest"),
    refusedImportItems: new Set(strings(value, "refusedImportItems")),
    airgappedRefusedRequests: new Set(strings(value, "airgappedRefusedRequests")),
    airgappedRefusedImportItems: new Set(strings(value, "airgappedRefusedImportItems")),
    airgappedRefusalReasons: reasons(value, "airgappedRefusalReasons"),
    airgappedThreadConfig: isObject(value.airgappedThreadConfig) ? value.airgappedThreadConfig : (() => { throw new Error("policy.json: `airgappedThreadConfig` must be an object"); })(),
    promptThreadConfig: new Map(
      Object.entries(value.promptThreadConfig === undefined ? {} : isObject(value.promptThreadConfig) ? value.promptThreadConfig : (() => { throw new Error("policy.json: `promptThreadConfig` must be an object"); })()).map(([name, config]) => {
        if (!isObject(config)) throw new Error(`policy.json: the config of the prompt \`${name}\` must be an object`);
        return [name, config] as [string, JsonObject];
      }),
    ),
    windowToolsField: string(value, "windowToolsField"),
    bridgeWindowTools: new Set(strings(value, "bridgeWindowTools")),
    browserField: string(value, "browserField"),
    browserThreadConfig: isObject(value.browserThreadConfig) ? value.browserThreadConfig : (() => { throw new Error("policy.json: `browserThreadConfig` must be an object"); })(),
    windowTools: new Map(Object.entries(isObject(value.windowTools) ? value.windowTools : (() => { throw new Error("policy.json: `windowTools` must be an object"); })()) as [string, unknown][]),
    desktopAccount: accountMessages(value.desktopAccount),
    adminActions: adminCatalogue(value.adminActions),
    answersOnly: answersOnlyProfile(value.answersOnly),
  };
  for (const [name, spec] of policy.windowTools) {
    if (!validWindowToolSpec(name, spec)) throw new Error(`policy.json: the window tool \`${name}\` must carry its own name`);
  }
  if (![...policy.bridgeWindowTools].every((name) => policy.windowTools.has(name))) {
    throw new Error("policy.json: every bridge window tool must also be a window tool");
  }
  if (![...policy.scratchPrompts].every((name) => policy.namedPrompts.has(name))) {
    throw new Error("policy.json: every scratch prompt must also be a named prompt");
  }
  if (![...policy.repoPrompts].every((name) => policy.namedPrompts.has(name))) {
    throw new Error("policy.json: every repo prompt must also be a named prompt");
  }
  if ([...policy.repoPrompts].some((name) => policy.scratchPrompts.has(name))) {
    throw new Error("policy.json: a repo prompt cannot also be a scratch prompt");
  }
  if (![...policy.bridgeAllowedRequests].every((method) => policy.allowedRequests.has(method))) {
    throw new Error("policy.json: every request a phone bridge may send must be allowed");
  }
  if (![...policy.airgappedRefusedRequests].every((method) => policy.allowedRequests.has(method))) {
    throw new Error("policy.json: every request refused at airgapped on must be allowed at off");
  }
  for (const method of policy.airgappedRefusalReasons.keys()) {
    if (!policy.airgappedRefusedRequests.has(method)) throw new Error(`policy.json: \`${method}\` has a reason to be refused at on but is not refused there`);
  }
  if (![...policy.promptOpeners].every((method) => policy.threadOpeners.has(method))) {
    throw new Error("policy.json: every prompt opener must also be a thread opener");
  }
  if (![...policy.answersOnly.allowedRequests].every((method) => policy.bridgeAllowedRequests.has(method))) {
    throw new Error("policy.json: every request an answers-only link may send must be one a phone bridge may send");
  }
  if (!policy.namedPrompts.has(policy.answersOnly.prompt) || !policy.scratchPrompts.has(policy.answersOnly.prompt)) {
    throw new Error("policy.json: the answers-only prompt must be a scratch prompt");
  }
  if (!/^[a-z]+$/.test(policy.answersOnly.folder)) throw new Error("policy.json: `answersOnly.folder` must be lowercase letters");
  return policy;
}

const CONTROL = /[\u0000-\u001f\u007f-\u009f]/;

/**
 * Checks an account message from the desktop window (`desktopAccount`): a type the policy names,
 * exactly its fields, each of its kind. Returns the message unchanged; a refusal names the message
 * and the field, never what the field held, so a password cannot reach a log through an error.
 */
export function vetDesktopAccount(message: unknown, policy: Policy = POLICY): JsonObject {
  if (!isObject(message) || typeof message.type !== "string") throw new Error("an account message must name its type");
  const fields = policy.desktopAccount.get(message.type);
  if (!fields) throw new Error("not an account message the policy names");
  const type = message.type;
  for (const key of Object.keys(message)) {
    if (key !== "type" && !fields.has(key)) throw new Error(`\`${type}\` carries a field the policy does not name`);
  }
  for (const [key, field] of fields) {
    const item = message[key];
    const ok =
      field.kind === "oneOf" ? typeof item === "string" && field.values.has(item)
      : field.kind === "text" ? typeof item === "string" && item.length > 0 && item.length <= ACCOUNT_TEXT_MAX && !CONTROL.test(item)
      : typeof item === "string" && item.length <= ACCOUNT_SECRET_MAX;
    if (!ok) throw new Error(`\`${type}\`: \`${key}\` is missing or not ${field.kind === "oneOf" ? "one of its values" : field.kind === "text" ? `text of 1 to ${ACCOUNT_TEXT_MAX} characters` : `a secret of at most ${ACCOUNT_SECRET_MAX} characters`}`);
  }
  return message;
}

// Admin mode (specs/DREAMFERENCE_RAGON_ADMIN_UI.md §6, §7): the action catalogue `adminActions`,
// checked here as in `ragon-rs/web/src/policy.rs` and `dreamference/admin/catalogue.py`, against
// the cases of `ragon-rs/web/vectors/admin.json`. A refusal names the message, the action and the
// field, never what a field held.

/** The `adminActions` section, checked at parse time. */
export interface AdminCatalogue {
  messages: Readonly<Record<string, Readonly<Record<string, unknown>>>>;
  pickLists: Readonly<JsonObject>;
  noPage: Readonly<JsonObject>;
  actions: Readonly<Record<string, AdminAction>>;
  settingsFields?: Readonly<Record<string, Readonly<Record<string, string>>>>;
}

/** One action of the catalogue, as `policy.json` writes it. */
export interface AdminAction {
  inputs: Readonly<Record<string, unknown>>;
  risk: AdminRisk;
  long: boolean;
  root: string;
  network: boolean;
  cuts: boolean;
  wave: number;
  fleet?: boolean;
  planned?: string;
  oneOf?: readonly (readonly string[])[];
  atMostOne?: readonly (readonly string[])[];
  inherit?: string;
  noKey?: boolean;
  when?: readonly AdminRule[];
}

interface AdminRule { field: string; equals?: unknown; present?: boolean; keyRefused?: boolean; risk?: AdminRisk; long?: boolean; network?: boolean; cuts?: boolean }

export type AdminRisk = "read" | "change" | "risky" | "danger";
export const ADMIN_RISKS: readonly AdminRisk[] = ["read", "change", "risky", "danger"];
const ADMIN_ROOTS = ["none", "helper", "manual"];
export const ADMIN_LIST_MAX = 64;
export const ADMIN_TEXT_MAX = 256;
export const ADMIN_SECRET_MAX = 1024;
const ADMIN_PICK_MAX = 256;
const ADMIN_SETTINGS_MAX = 64;
const ADMIN_DURATION_MAX_S = 30 * 86400;

/** A refused admin message or action input; the text never holds a field's value. */
export class AdminRefusal extends Error {}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const ADMIN_PATTERNS: Readonly<Record<string, RegExp>> = {
  name: /^[a-z0-9][a-z0-9-]{0,62}$/,
  username: /^[A-Za-z0-9._-]{1,32}$/,
  nodeId: UUID,
  uuid: UUID,
  jobId: /^[0-9a-f]{16}$/,
  hash: /^[0-9a-f]{64}$/,
  phone: /^\+[0-9]{6,15}$/,
  memory: /^[1-9][0-9]{0,3}G$/,
  sweInstance: /^[A-Za-z0-9_.-]{1,100}__[A-Za-z0-9_.-]{1,100}-[0-9]{1,7}$/,
  id: /^[A-Za-z0-9._-]{1,128}$/,
};
const DURATION = /^([1-9][0-9]{0,5})([smhd])$/;
const UNIT_S: Readonly<Record<string, number>> = { s: 1, m: 60, h: 3600, d: 86400 };
const TIME = /^([01][0-9]|2[0-3]):[0-5][0-9]$/;
const DATE = /^([0-9]{4})-([0-9]{2})-([0-9]{2})$/;
const LABEL = /^[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?$/;
const PART = /^[A-Za-z0-9._-]{1,100}$/;
const SHARD = /^([1-9][0-9]?)\/([1-9][0-9]?)$/;
const INT_KIND = /^int:(-?[0-9]+)\.\.(-?[0-9]+)$/;
const BASE64 = /^[A-Za-z0-9+/]*={0,2}$/;
const FIELD_NAME = /^[A-Za-z][A-Za-z0-9]{0,63}$/;
const DIGITS = /^[0-9]{1,9}$/;
const PLAIN_KINDS = new Set(["bool", "port", "duration", "model", "text", "secret", "time", "timeRange", "date", "hostname", "hostPort", "repo", "shard", "action", "action:fleet", "action:safe", "inputs", "settings", ...Object.keys(ADMIN_PATTERNS)]);

const own = (table: object, key: string): boolean => Object.hasOwn(table, key);
const codePoints = (value: string): number => [...value].length;

function adminField(spec: unknown): [string | readonly string[], boolean] {
  if (Array.isArray(spec)) {
    if (spec.length === 0 || !spec.every((item) => typeof item === "string")) throw new Error("policy.json: a field's values must be strings");
    return [spec as string[], false];
  }
  if (typeof spec !== "string" || spec === "") throw new Error("policy.json: a field must be a kind or a list of values");
  return spec.endsWith("?") ? [spec.slice(0, -1), true] : [spec, false];
}

function durationSeconds(value: string): number | null {
  const match = DURATION.exec(value);
  return match ? Number(match[1]) * UNIT_S[match[2]] : null;
}

function checkAdminKind(kind: string, section: AdminCatalogue): void {
  if (PLAIN_KINDS.has(kind)) return;
  if (kind.startsWith("list:")) {
    const inner = kind.slice(5);
    if (inner.startsWith("list:") || ["inputs", "settings", "bool"].includes(inner)) throw new Error(`policy.json: \`${kind}\`: a list cannot hold that kind`);
    checkAdminKind(inner, section);
    return;
  }
  const range = INT_KIND.exec(kind);
  if (range) {
    if (Number(range[1]) > Number(range[2])) throw new Error(`policy.json: \`${kind}\`: an empty range`);
    return;
  }
  if (kind.startsWith("duration:")) {
    if (durationSeconds(kind.slice(9)) === null) throw new Error(`policy.json: \`${kind}\`: a duration cap out of form`);
    return;
  }
  if (kind.startsWith("text:") && DIGITS.test(kind.slice(5)) && Number(kind.slice(5)) > 0) return;
  if (kind.startsWith("one:") && kind.slice(4).split("|").every((item) => item !== "")) return;
  if (kind.startsWith("upload:")) {
    const parts = kind.split(":");
    if (parts.length === 3 && parts[1] !== "" && DIGITS.test(parts[2])) return;
  }
  if (kind.startsWith("pick:")) {
    const source = kind.slice(5);
    if (own(section.pickLists, source) || (own(section.actions, source) && section.actions[source].risk === "read")) return;
    throw new Error(`policy.json: \`${kind}\` names neither a picker list nor a read action`);
  }
  throw new Error(`policy.json: \`${kind}\` is not a field kind`);
}

function checkAdminFields(fields: unknown, owner: string, section: AdminCatalogue): void {
  if (!isObject(fields)) throw new Error(`policy.json: the fields of \`${owner}\` must be an object`);
  for (const spec of Object.values(fields)) {
    const [kind] = adminField(spec);
    if (typeof kind === "string") checkAdminKind(kind, section);
  }
}

/** Parses and checks `adminActions`, as policy.rs and the runner do. */
export function adminCatalogue(value: unknown): AdminCatalogue {
  if (!isObject(value) || !isObject(value.actions) || !isObject(value.pickLists) || !isObject(value.messages) || !isObject(value.noPage)) {
    throw new Error("policy.json: `adminActions` must carry messages, pickLists, noPage and actions");
  }
  const section = value as unknown as AdminCatalogue;
  for (const [type, fields] of Object.entries(section.messages)) checkAdminFields(fields, type, section);
  for (const [name, action] of Object.entries(section.actions)) {
    if (!isObject(action) || !ADMIN_RISKS.includes(action.risk) || !ADMIN_ROOTS.includes(action.root)) {
      throw new Error(`policy.json: \`${name}\`: a risk or root the catalogue does not define`);
    }
    checkAdminFields(action.inputs, name, section);
    const named = [...(action.oneOf ?? []).flat(), ...(action.atMostOne ?? []).flat(), ...(action.when ?? []).map((rule) => rule.field)];
    if (action.inherit !== undefined) named.push(action.inherit);
    if (named.some((field) => !own(action.inputs, field))) throw new Error(`policy.json: \`${name}\`: a rule names a field the action does not take`);
    if ((action.when ?? []).some((rule) => !ADMIN_RISKS.includes(rule.risk ?? "read"))) throw new Error(`policy.json: \`${name}\`: a rule raises to an unknown risk`);
  }
  return section;
}

function isAdminText(value: unknown, longest: number, shortest = 1): value is string {
  if (typeof value !== "string") return false;
  const length = codePoints(value);
  return shortest <= length && length <= longest && !CONTROL.test(value);
}

function isDate(value: string): boolean {
  const match = DATE.exec(value);
  if (!match) return false;
  const [year, month, day] = [Number(match[1]), Number(match[2]), Number(match[3])];
  const leap = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
  const days = [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
  return month >= 1 && month <= 12 && day >= 1 && day <= days[month - 1];
}

const isHostname = (value: string): boolean => value.length > 0 && value.length <= 253 && value.split(".").every((label) => LABEL.test(label));
const isPathPart = (value: string): boolean => PART.test(value) && value !== "." && value !== "..";
const isWhole = (value: unknown): value is number => typeof value === "number" && Number.isInteger(value);
/** Whether an admin API key may carry the action: no `noKey`, no `inherit` and no `when` rule (either can raise the class to danger), except one whose calls are refused to every key. */
const keyMayHold = (action: AdminAction): boolean => action.risk !== "danger" && action.noKey !== true && (action.when ?? []).every((rule) => rule.keyRefused === true) && action.inherit === undefined;
const count = (value: string, char: string): number => value.split(char).length - 1;

/** A field counts as given when present, and a bool only when true. */
const present = (inputs: JsonObject, field: string): boolean => own(inputs, field) && inputs[field] !== false;

class AdminVetter {
  constructor(private readonly section: AdminCatalogue, private readonly lists: Readonly<Record<string, readonly string[]>>) {}

  value(kind: string | readonly string[], value: unknown, siblings: JsonObject): string | null {
    if (typeof kind !== "string") return typeof value === "string" && kind.includes(value) ? null : "not one of its values";
    if (kind.startsWith("list:")) return this.listValue(kind.slice(5), value, siblings);
    if (kind === "bool") return typeof value === "boolean" ? null : "not true or false";
    if (kind === "port" || kind.startsWith("int:")) {
      const [low, high] = kind === "port" ? [1024, 65535] : kind.slice(4).split("..").map(Number);
      return isWhole(value) && low <= value && value <= high ? null : `not a whole number in ${low}..${high}`;
    }
    if (kind === "inputs") return this.inputsValue(value, siblings);
    if (kind === "settings") return this.settingsValue(value, siblings);
    if (kind.startsWith("upload:")) return uploadValue(kind, value);
    if (typeof value !== "string") return "not a string";
    return this.stringValue(kind, value);
  }

  /** The settings of a section: each key listed in `settingsFields`, each of its listed kind. */
  private settingsValue(value: unknown, siblings: JsonObject): string | null {
    if (!isObject(value) || Object.keys(value).length > ADMIN_SETTINGS_MAX) return `not an object of at most ${ADMIN_SETTINGS_MAX} settings`;
    const table = this.section.settingsFields;
    const fields = typeof siblings.section === "string" && table && own(table, siblings.section) ? table[siblings.section] : {};
    for (const [key, item] of Object.entries(value)) {
      if (!FIELD_NAME.test(key)) return "a setting with a name out of form";
      if (!own(fields, key)) return "a setting the section does not list";
      const why = this.value(fields[key], item, siblings);
      if (why) return `a setting that is ${why}`;
    }
    return null;
  }

  private listValue(inner: string, value: unknown, siblings: JsonObject): string | null {
    if (!Array.isArray(value) || value.length < 1 || value.length > ADMIN_LIST_MAX) return `not a list of 1 to ${ADMIN_LIST_MAX} values`;
    if (new Set(value.map((item) => JSON.stringify(item))).size !== value.length) return "a list with a value twice";
    for (const item of value) {
      const why = this.value(inner, item, siblings);
      if (why) return `a list item is ${why}`;
    }
    return null;
  }

  private stringValue(kind: string, value: string): string | null {
    if (own(ADMIN_PATTERNS, kind)) return ADMIN_PATTERNS[kind].test(value) ? null : `not a ${kind}`;
    if (kind === "secret") {
      const length = codePoints(value);
      return length >= 1 && length <= ADMIN_SECRET_MAX ? null : `not a secret of 1 to ${ADMIN_SECRET_MAX} characters`;
    }
    if (kind === "text" || kind.startsWith("text:")) {
      const longest = kind === "text" ? ADMIN_TEXT_MAX : Number(kind.slice(5));
      if (value.startsWith("-")) return "text that starts with -";
      return isAdminText(value, longest) ? null : `not text of 1 to ${longest} characters`;
    }
    if (kind === "duration" || kind.startsWith("duration:")) {
      const seconds = durationSeconds(value);
      const limit = kind === "duration" ? ADMIN_DURATION_MAX_S : durationSeconds(kind.slice(9)) ?? 0;
      if (seconds === null) return "not a duration: out of form";
      return seconds <= limit ? null : "not a duration: longer than allowed";
    }
    if (kind.startsWith("one:")) return kind.slice(4).split("|").includes(value) ? null : "not one of its values";
    if (kind.startsWith("pick:")) return this.pickValue(kind.slice(5), value);
    if (kind.startsWith("action")) return this.actionValue(kind, value);
    let ok: boolean;
    switch (kind) {
      case "model": ok = value.length <= 200 && count(value, "/") <= 1 && value.split("/").every(isPathPart); break;
      case "time": ok = TIME.test(value); break;
      case "timeRange": ok = count(value, "-") === 1 && value.split("-").every((part) => TIME.test(part)); break;
      case "date": ok = isDate(value); break;
      case "hostname": ok = isHostname(value); break;
      case "hostPort": ok = hostPort(value); break;
      case "repo": ok = count(value, "/") === 1 && value.split("/").every(isPathPart); break;
      case "shard": ok = shard(value); break;
      default: ok = false;
    }
    return ok ? null : `not a ${kind}`;
  }

  private pickValue(source: string, value: string): string | null {
    const known = own(this.lists, source) ? this.lists[source] : undefined;
    const listed = known !== undefined && known.includes(value);
    // A `/` that only joins names (`owner/model`) passes for a value that is exactly in its list.
    const inside = !value.includes("\\") && value.split("/").every((part) => part !== "." && part !== "..");
    if (!isAdminText(value, ADMIN_PICK_MAX) || !inside || (value.includes("/") && !listed)) return "not a value a list returns";
    return known !== undefined && !listed ? "not in its list" : null;
  }

  private actionValue(kind: string, value: string): string | null {
    if (!own(this.section.actions, value)) return "not an action of the catalogue";
    const action = this.section.actions[value];
    if (kind === "action:fleet" && action.fleet !== true) return "not an action that runs on a fleet";
    if (kind === "action:safe" && !keyMayHold(action)) return "an action no admin API key may hold";
    return null;
  }

  private inputsValue(value: unknown, siblings: JsonObject): string | null {
    const name = siblings.action;
    if (typeof name !== "string" || !own(this.section.actions, name)) return "inputs of an unknown action";
    try {
      this.inputs(name, value);
    } catch (refusal) {
      if (refusal instanceof AdminRefusal) return `[${refusal.message}]`;
      throw refusal;
    }
    return null;
  }

  /** Checks `given` against `specs`: no unknown field, every required one present, each of its kind. */
  fields(owner: string, specs: Readonly<Record<string, unknown>>, given: JsonObject): void {
    for (const key of Object.keys(given)) {
      if (!own(specs, key)) throw new AdminRefusal(`\`${owner}\` carries ${FIELD_NAME.test(key) ? `\`${key}\`` : "a field"}, which the catalogue does not name`);
    }
    for (const [key, spec] of Object.entries(specs)) {
      const [kind, optional] = adminField(spec);
      if (!own(given, key)) {
        if (optional || kind === "bool") continue;
        throw new AdminRefusal(`\`${owner}\`: \`${key}\` is missing`);
      }
      if (clearsField(owner, key, given[key])) continue;
      const grantKind = owner === "admin.key.mint" && key === "actions" && !own(given, "scope") ? "list:action:safe" : kind;
      const why = this.value(grantKind, given[key], given);
      if (why) throw new AdminRefusal(`\`${owner}\`: \`${key}\` is ${why}`);
    }
  }

  /** Checks an action's inputs, the field kinds and then the one-of rules. */
  inputs(name: string, inputs: unknown): void {
    if (!isObject(inputs)) throw new AdminRefusal(`\`${name}\`: the inputs are not an object`);
    const action = this.section.actions[name];
    this.fields(name, action.inputs, inputs);
    if (action.oneOf && action.oneOf.length > 0) {
      const hits = action.oneOf.filter((group) => group.some((field) => present(inputs, field))).length;
      if (hits !== 1) throw new AdminRefusal(`\`${name}\`: needs exactly one of ${action.oneOf.map((group) => "`" + group.join("`+`") + "`").join(" or ")}`);
    }
    for (const group of action.atMostOne ?? []) {
      if (group.filter((field) => present(inputs, field)).length > 1) throw new AdminRefusal(`\`${name}\`: takes at most one of ${group.map((field) => `\`${field}\``).join(", ")}`);
    }
  }
}

/** Whether `value` clears this field of a saved group or person (also in policy.rs and catalogue.py): an empty
 * member list, or null for a limit. Every other optional field is left out, never empty. */
export function clearsField(owner: string, key: string, value: unknown): boolean {
  if (owner !== "node.group.set" && owner !== "node.user.limits") return false;
  if (key === "members" && owner === "node.group.set") return Array.isArray(value) && value.length === 0;
  return (key === "sessions" || key === "tokensPerDay") && value === null;
}

function hostPort(value: string): boolean {
  const colon = value.indexOf(":");
  if (colon < 0) return isHostname(value);
  const port = value.slice(colon + 1);
  return isHostname(value.slice(0, colon)) && DIGITS.test(port) && Number(port) >= 1 && Number(port) <= 65535;
}

function shard(value: string): boolean {
  const match = SHARD.exec(value);
  return match !== null && Number(match[1]) <= Number(match[2]) && Number(match[2]) <= ADMIN_LIST_MAX;
}

function uploadValue(kind: string, value: unknown): string | null {
  const [, wanted, most] = kind.split(":");
  const keys = isObject(value) ? Object.keys(value).sort().join(",") : "";
  if (!isObject(value) || keys !== "data,name,size,type") return "not an upload of name, type, size and data";
  const { name, size, data } = value;
  if (!isAdminText(name, ADMIN_TEXT_MAX) || name.includes("/") || name.includes("\\") || name === "." || name === ".." || value.type !== wanted) {
    return `not a ${wanted} upload with a plain file name`;
  }
  if (!isWhole(size) || size < 0 || size > Number(most)) return `an upload over ${most} bytes`;
  if (typeof data !== "string" || data.length % 4 !== 0 || !BASE64.test(data)) return "an upload whose data is not base64";
  const padding = data.length - data.replace(/=+$/, "").length;
  return (data.length / 4) * 3 - padding === size ? null : "an upload whose data does not match its size";
}

/**
 * Checks one Admin mode message against the catalogue. `lists` are the picker lists known so far:
 * a `pick:` value is checked against its list when the list is there, and only for its form
 * otherwise. Returns the message unchanged; throws `AdminRefusal`, whose text never holds a value.
 */
export function vetAdminMessage(message: unknown, lists: Readonly<Record<string, readonly string[]>> = {}, policy: Policy = POLICY): JsonObject {
  if (!isObject(message) || typeof message.type !== "string") throw new AdminRefusal("an admin message must name its type");
  const section = policy.adminActions;
  if (!own(section.messages, message.type)) throw new AdminRefusal("not an admin message the catalogue names");
  const { type, ...body } = message;
  new AdminVetter(section, lists).fields(type as string, section.messages[type as string], body);
  return message;
}

/** Checks one action's inputs, as the host does again before it forwards the action. */
export function vetAdminInputs(action: string, inputs: unknown, lists: Readonly<Record<string, readonly string[]>> = {}, policy: Policy = POLICY): void {
  if (!own(policy.adminActions.actions, action)) throw new AdminRefusal("not an action of the catalogue");
  new AdminVetter(policy.adminActions, lists).inputs(action, inputs);
}

/** Resolves the action flags after input rules and inheritance. Use the resolved risk
 * for confirmation. A fleet export with accounts resolves to danger and needs step-up
 * on every connection. The primary enforces step-up.
 */
export function adminEffective(action: string, inputs: JsonObject, policy: Policy = POLICY): { risk: AdminRisk; root: string; long: boolean; network: boolean; cuts: boolean } {
  const entry = policy.adminActions.actions[action];
  const result = { risk: entry.risk, root: entry.root, long: entry.long, network: entry.network, cuts: entry.cuts };
  const higher = (left: AdminRisk, right: AdminRisk): AdminRisk => (ADMIN_RISKS.indexOf(right) > ADMIN_RISKS.indexOf(left) ? right : left);
  if (entry.inherit !== undefined) {
    const inner = adminEffective(inputs[entry.inherit] as string, isObject(inputs.inputs) ? inputs.inputs : {}, policy);
    result.risk = higher(result.risk, inner.risk);
    if (ADMIN_ROOTS.indexOf(inner.root) > ADMIN_ROOTS.indexOf(result.root)) result.root = inner.root;
    result.long ||= inner.long;
    result.network ||= inner.network;
    result.cuts ||= inner.cuts;
  }
  for (const rule of entry.when ?? []) {
    const hit = rule.present ? present(inputs, rule.field) : own(inputs, rule.field) && inputs[rule.field] === rule.equals;
    if (!hit) continue;
    if (rule.risk !== undefined) result.risk = higher(result.risk, rule.risk);
    result.long ||= rule.long === true;
    result.network ||= rule.network === true;
    result.cuts ||= rule.cuts === true;
  }
  return result;
}

/** The compiled-in policy, parsed once the admin kinds above are defined. */
export const POLICY: Policy = parsePolicy(policyFile);

/**
 * The prompt a message names, when the policy will need its composed text: a prompt opener naming
 * an allowed prompt other than `default`. The host composes it before vetting, because composing
 * runs `ragon` and vetting does not wait.
 */
export function namedPrompt(message: unknown, policy: Policy = POLICY): string | null {
  if (!isObject(message) || typeof message.method !== "string" || !policy.promptOpeners.has(message.method)) return null;
  const name = isObject(message.params) ? message.params[policy.promptField] : undefined;
  return typeof name === "string" && name !== "default" && policy.namedPrompts.has(name) ? name : null;
}

/**
 * The thread whose air-gap level decides a request refused at `on`, when it names one (a `!`
 * command names its thread; an install does not, and takes the configured level). The host
 * resolves that thread's level before vetting, failing closed.
 */
export function airgapThread(message: unknown, policy: Policy = POLICY): string | null {
  if (!isObject(message) || typeof message.method !== "string" || !("id" in message) || !policy.airgappedRefusedRequests.has(message.method)) return null;
  return threadIdOf(message);
}

function threadIdOf(message: JsonObject): string | null {
  const thread = isObject(message.params) ? message.params.threadId : undefined;
  return typeof thread === "string" ? thread : null;
}

/**
 * The thread a message from the app-server describes and the folder it works in, if it carries one
 * (`thread/started`, and the answers to `thread/start|resume|fork|read`): the host keeps it, so a
 * thread's level is read with its own repository's configuration file.
 */
export function threadPlace(value: unknown): { thread: string; cwd: string } | null {
  if (!isObject(value)) return null;
  const holder = isObject(value.params) && isObject(value.params.thread) ? value.params.thread : isObject(value.result) && isObject(value.result.thread) ? value.result.thread : null;
  if (!holder || typeof holder.id !== "string" || typeof holder.cwd !== "string") return null;
  return { thread: holder.id, cwd: holder.cwd };
}

/**
 * Whether vetting a message depends on the air-gap level: a request refused at `on`, an import, or
 * a thread opener. The host asks `ragon airgapped` beforehand, only for these.
 */
export function levelMatters(message: unknown, policy: Policy = POLICY): boolean {
  if (!isObject(message) || typeof message.method !== "string" || !("id" in message)) return false;
  const method = message.method;
  return policy.airgappedRefusedRequests.has(method) || policy.threadOpeners.has(method) || method === policy.importRequest;
}

/** The prompt with a config of its own whose threads live in `folder` (`<prompt>-<hex>`). */
function promptOfFolder(policy: Policy, folder: string): string | undefined {
  const base = folder.split("/").pop() ?? folder;
  return [...policy.promptThreadConfig.keys()].find((prompt) => base.startsWith(`${prompt}-`));
}

/** Puts a thread in its scratch folder: whatever the page said about where it works and what it may write is replaced. */
function confine(policy: Policy, params: JsonObject, folder: string): void {
  for (const field of policy.scratchFields) delete params[field];
  params.cwd = folder;
  params.sandbox = policy.scratchSandbox;
}

/** The thread-opening field that carries the window's "Show as code / Show as files" choice; the policy reads it and removes it. */
export const DESK_VIEW_FIELD = "deskView";

/** The configuration key that sets the `PATH` of a thread's shell commands (Codex's `shell_environment_policy`). */
export const DESK_PATH_KEY = "shell_environment_policy.set.PATH";

function vetThreadParams(policy: Policy, method: string, original: JsonObject, prompts: PromptSource): JsonObject {
  // The window's choice is read here and never sent on. A `PATH` is never taken from the page: the
  // override is built from the folder alone, and only for a desk folder.
  const asked: JsonObject = { ...original };
  const viewAsked = asked[DESK_VIEW_FIELD];
  delete asked[DESK_VIEW_FIELD];
  if (viewAsked !== undefined && viewAsked !== "files" && viewAsked !== "code") throw new Error(`\`${DESK_VIEW_FIELD}\` must be "files" or "code"`);
  const vetted = vetThreadFields(policy, method, asked, prompts);
  // Only a folder the page named and the policy left alone: an Ask thread's scratch folder replaces
  // the page's, and an Ask thread does no desk work.
  const path = typeof vetted.cwd === "string" && vetted.cwd === asked.cwd ? prompts.deskShellPath?.(vetted.cwd, (viewAsked as "files" | "code" | undefined) ?? null) : null;
  if (typeof path === "string") {
    const config = isObject(vetted.config) ? { ...vetted.config } : {};
    config[DESK_PATH_KEY] = path;
    vetted.config = config;
  }
  return vetted;
}

function vetThreadFields(policy: Policy, method: string, original: JsonObject, prompts: PromptSource): JsonObject {
  const params: JsonObject = { ...original };
  for (const field of policy.droppedThreadFields) delete params[field];
  // A resumed or forked Ask thread stays where it was started, unless a fork continues it in a Work
  // folder (a project's, DESKTOP §16 B33): a Work thread there, with the sandbox an Ask folder gets
  // and nothing broader, and without its prompt's config.
  let existing = typeof params.threadId === "string" ? prompts.scratchFolderOf(params.threadId) : null;
  const moved = existing !== null && method === policy.forkRequest && typeof params.cwd === "string" && prompts.workFolder?.(params.cwd) === true ? params.cwd : null;
  if (moved !== null) existing = null;
  if (moved !== null || existing !== null) confine(policy, params, moved ?? (existing as string));
  // A resumed or forked chat-work thread stays in its recorded checkout with its sandbox and on-request approvals.
  const existingRepoCwd = typeof params.threadId === "string" ? prompts.repoThreadCwd(params.threadId) : null;
  if (existingRepoCwd !== null) {
    for (const field of policy.scratchFields) delete params[field];
    params.cwd = existingRepoCwd;
    const readOnly = prompts.repoCheckout(existingRepoCwd) === true;
    Object.assign(params, readOnly ? policy.repoReadOnlyThreadParams : policy.repoThreadParams);
  }
  if (policy.windowToolsField in params) {
    const names = params[policy.windowToolsField];
    delete params[policy.windowToolsField];
    if (!Array.isArray(names) || !names.every((name) => typeof name === "string")) throw new Error(`\`${policy.windowToolsField}\` must list tool names`);
    const seen = new Set<string>();
    const tools: unknown[] = [];
    for (const name of names as string[]) {
      const spec = policy.windowTools.get(name);
      if (spec === undefined) throw new Error(`no window tool named "${name}"`);
      if (prompts.isBridge() && !policy.bridgeWindowTools.has(name)) {
        throw new Error(`a phone bridge does not offer the window tool "${name}"`);
      }
      if (seen.has(name)) continue;
      seen.add(name);
      if (name === "automation_update" && prompts.automationsEnabled?.() === false) continue;
      appendDynamicTool(tools, spec);
    }
    if (tools.length) params.dynamicTools = tools;
  }
  // `@Browser` in Work's composer (BROWSER_USE §10.3): the host's own word, not the page's, decides
  // whether the switch exists; at `on` and for managed requirements it never does.
  let browser = false;
  if (policy.browserField in params) {
    const asked = params[policy.browserField];
    delete params[policy.browserField];
    if (typeof asked !== "boolean") throw new Error(`\`${policy.browserField}\` must be true or false`);
    browser = asked;
  }
  // At `on` the thread starts without plugins, whatever the page asked (`config` is dropped).
  let config: JsonObject = prompts.airgappedOn(null)
    ? { ...policy.airgappedThreadConfig }
    : browser && !prompts.isBridge() && !(policy.promptField in params) && prompts.browserSwitchable?.() === true
      ? { ...policy.browserThreadConfig }
      : {};
  // A resumed thread of a prompt with a config of its own is known by its folder's name.
  const resumedAs = existing === null ? undefined : promptOfFolder(policy, existing);
  if (resumedAs !== undefined) config = { ...config, ...policy.promptThreadConfig.get(resumedAs) };
  if (existingRepoCwd !== null) {
    for (const prompt of policy.repoPrompts) {
      if (policy.promptThreadConfig.has(prompt)) config = { ...config, ...policy.promptThreadConfig.get(prompt) };
    }
  }
  const named = policy.promptField in params;
  const name = params[policy.promptField];
  delete params[policy.promptField];
  if (named && typeof name !== "string") throw new Error(`\`${policy.promptField}\` must name a prompt`);
  if (typeof name === "string" && !policy.namedPrompts.has(name)) {
    throw new Error(`no prompt named "${name}" may be chosen here; named prompts: ${[...policy.namedPrompts].sort().join(", ")}`);
  }
  if (
    policy.promptOpeners.has(method) &&
    prompts.isBridge() &&
    !(typeof name === "string" && (policy.scratchPrompts.has(name) || policy.repoPrompts.has(name)))
  ) {
    throw new Error("a phone bridge starts only Ask threads or chat-work threads in a forge checkout");
  }
  if (
    !policy.promptOpeners.has(method) &&
    prompts.isBridge() &&
    existing === null &&
    existingRepoCwd === null
  ) {
    throw new Error("a phone bridge resumes only Ask threads or chat-work threads");
  }
  if (typeof name === "string" && policy.promptThreadConfig.has(name)) config = { ...config, ...policy.promptThreadConfig.get(name) };
  if (Object.keys(config).length) params.config = config;
  if (typeof name !== "string") return params;
  if (policy.repoPrompts.has(name)) {
    const readOnly = typeof params.cwd === "string" ? prompts.repoCheckout(params.cwd) : null;
    if (readOnly === null) {
      throw new Error("a chat-work thread starts only in a checkout ragon web made for it");
    }
    // Its checkout is its only place and the pinned sandbox its only one: no permissions profile or
    // extra workspace roots asked beside them.
    for (const field of policy.scratchFields) if (field !== "cwd") delete params[field];
    Object.assign(params, readOnly ? policy.repoReadOnlyThreadParams : policy.repoThreadParams);
  }
  // `default` is what the launcher's catalog already carries: setting it again would only freeze
  // today's text into the thread.
  if (name !== "default") params.baseInstructions = prompts.composed(name);
  if (policy.scratchPrompts.has(name)) confine(policy, params, prompts.newScratchFolder());
  return params;
}

/**
 * Removes the items an import may not carry (`refusedImportItems`, and at `on`
 * `airgappedRefusedImportItems`: plugins, whose sources are fetched from the network); the others
 * are imported as asked. An item that does not name its type, or an import left with nothing to
 * do, is refused rather than guessed at.
 */
function vetImportParams(policy: Policy, original: JsonObject, airgappedOn: boolean): JsonObject {
  const items = original.migrationItems;
  if (!Array.isArray(items)) throw new Error("an import must list its migrationItems");
  const kept = items.filter((item) => {
    const kind = isObject(item) ? item.itemType : undefined;
    if (typeof kind !== "string") throw new Error("every migration item must name its itemType");
    return !policy.refusedImportItems.has(kind) && !(airgappedOn && policy.airgappedRefusedImportItems.has(kind));
  });
  if (kept.length === 0) {
    throw new Error(
      airgappedOn ? "nothing left to import: plugins are not imported while airgapped is on, since their sources are fetched from the network" : "nothing left to import",
    );
  }
  return { ...original, migrationItems: kept };
}

/** Whether `threadId` is a thread of an answers-only folder (`<folder>-<hex>`). */
function isAnswersThread(threadId: unknown, prompts: PromptSource, policy: Policy): threadId is string {
  if (typeof threadId !== "string" || prompts.ownsAnswersThread?.(threadId) !== true) return false;
  const folder = prompts.scratchFolderOf(threadId);
  if (folder === null) return false;
  const separator = /^(?:[a-z]:\\|\\\\)/i.test(folder) ? "\\" : "/";
  return (folder.split(separator).pop() ?? "").startsWith(`${policy.answersOnly.folder}-`);
}

/**
 * The answers-only profile (GR-9, GR-13), as policy.rs holds it. Nothing the caller wrote is
 * forwarded as written: each allowed request is rebuilt from the few fields it may carry, and every
 * answer to a request of the server is refused, so an answers-only link approves nothing.
 */
function vetAnswersOnly(object: JsonObject, prompts: PromptSource, policy: Policy): JsonObject {
  const profile = policy.answersOnly;
  if (object.params !== undefined && object.params !== null && !isObject(object.params)) {
    throw new Error("a message's params must be a JSON object");
  }
  const params: JsonObject = isObject(object.params) ? object.params : {};
  const method = typeof object.method === "string" ? object.method : undefined;
  if (method !== undefined && "id" in object) {
    if (!profile.allowedRequests.has(method) || !policy.allowedRequests.has(method)) throw new Error(`an answers-only turn does not send ${method}`);
    const ownThread = (): string => {
      if (!isAnswersThread(params.threadId, prompts, policy)) throw new Error(`${method} names no thread of an answers-only turn`);
      return params.threadId as string;
    };
    let out: JsonObject = {};
    switch (method) {
      case "initialize": {
        // Only who the client says it is; its `capabilities` are not its to set. The experimental
        // API is on because the app-server refuses a thread with `dynamicTools` without it.
        const info: JsonObject = {};
        const given = isObject(params.clientInfo) ? params.clientInfo : {};
        for (const field of ["name", "title", "version"]) {
          if (typeof given[field] === "string" || given[field] === null) info[field] = given[field];
        }
        out = { clientInfo: info, capabilities: { experimentalApi: true } };
        break;
      }
      case "thread/start": {
        if (params[policy.promptField] !== profile.prompt) throw new Error(`an answers-only thread runs the ${profile.prompt} prompt`);
        const config: JsonObject = { ...profile.threadConfig };
        if (prompts.airgappedOn(null)) Object.assign(config, policy.airgappedThreadConfig);
        const folder = prompts.newScratchFolder(profile.folder);
        out = { config, baseInstructions: prompts.composed(profile.prompt), cwd: folder, ...profile.threadParams };
        if (!prompts.airgappedOn(null)) out.dynamicTools = [profile.searchTool];
        break;
      }
      case "thread/name/set":
        if (typeof params.name !== "string") throw new Error("thread/name/set needs a name");
        out = { threadId: ownThread(), name: params.name };
        break;
      case "turn/interrupt":
        out = { threadId: ownThread() };
        if (typeof params.turnId === "string") out.turnId = params.turnId;
        break;
      case "turn/start": {
        const thread = ownThread();
        if (!Array.isArray(params.input)) throw new Error("turn/start needs its input");
        for (const item of params.input) {
          const plain = isObject(item) && Object.keys(item).every((field) => field === "type" || field === "text" || field === "text_elements");
          if (!plain || typeof item.type !== "string" || !profile.inputTypes.has(item.type)) {
            throw new Error(`an answers-only turn takes ${[...profile.inputTypes].join(", ")} only, no file, image, skill or mention`);
          }
        }
        out = { sandboxPolicy: { type: "readOnly", networkAccess: false } };
        if ("approvalPolicy" in profile.threadParams) out.approvalPolicy = profile.threadParams.approvalPolicy;
        out.threadId = thread;
        out.input = params.input;
        break;
      }
      default:
        throw new Error(`an answers-only turn does not send ${method}`);
    }
    return { id: object.id, method, params: out };
  }
  if (method !== undefined) {
    if (!policy.allowedNotifications.has(method)) throw new Error(`an answers-only turn does not send the notification ${method}`);
    return { method };
  }
  throw new Error("an answers-only link answers no request of the server: it approves nothing");
}

// Also reserved by the launcher and the Web policy.
export const HEARTBEAT_CLIENT_ID_PREFIX = "ragon-heartbeat:";

/**
 * Checks a message the page wants to send, removes or sets what only the policy decides, and
 * returns the message to forward. `pending` holds the ids (as JSON) of server requests not yet
 * answered; answering one removes it, and an answer to anything else is refused, so the page
 * cannot invent approvals.
 */
export function vetOutgoing(message: unknown, pending: Set<string>, prompts: PromptSource, policy: Policy = POLICY): JsonObject {
  if (!isObject(message)) throw new Error("a message must be a JSON object");
  // The answers-only link is held to its own profile before any other rule is read.
  if (prompts.isAnswersOnly?.() === true) return vetAnswersOnly(message, prompts, policy);
  const object: JsonObject = { ...message };
  delete object.jsonrpc;
  // The app-server also reads a list of params, field by field in declaration order, so a list
  // would carry `sandbox` or `baseInstructions` past every rule below, which read only an object's
  // fields. Absent or null is left to the app-server, which refuses what needs params.
  if (object.params !== undefined && object.params !== null && !isObject(object.params)) {
    throw new Error("a message's params must be a JSON object");
  }
  const method = typeof object.method === "string" ? object.method : undefined;
  const key = "id" in object ? JSON.stringify(object.id) : undefined;
  if (method !== undefined && key !== undefined) {
    if (!policy.allowedRequests.has(method)) throw new Error(`the Ragon UI does not send ${method}`);
    if (prompts.isBridge() && !policy.bridgeAllowedRequests.has(method)) throw new Error(`a phone bridge does not send ${method}`);
    if (policy.airgappedRefusedRequests.has(method) && prompts.airgappedOn(threadIdOf(object))) {
      throw new Error(policy.airgappedRefusalReasons.get(method) ?? `airgapped is on: ${method} fetches a plugin or a marketplace with git outside the sandbox. Run ragon airgapped default off to install one.`);
    }
    if (isObject(object.params) && typeof object.params.clientUserMessageId === "string"
      && object.params.clientUserMessageId.startsWith(HEARTBEAT_CLIENT_ID_PREFIX)) {
      throw new Error("this message ID is reserved for scheduled heartbeats");
    }
    const namesPrompt = isObject(object.params) && policy.promptField in object.params;
    if (namesPrompt && !policy.promptOpeners.has(method)) {
      throw new Error(`a prompt can only be chosen when a thread is started, not by ${method}`);
    }
    const namesTools = isObject(object.params) && policy.windowToolsField in object.params;
    if (namesTools && !policy.promptOpeners.has(method)) {
      throw new Error(`window tools can only be named when a thread is started, not by ${method}`);
    }
    const namesBrowser = isObject(object.params) && policy.browserField in object.params;
    if (namesBrowser && method !== "thread/start") {
      throw new Error(`browser use can only be asked for when a thread is started, not by ${method}`);
    }
    if (policy.threadOpeners.has(method) && isObject(object.params)) {
      object.params = vetThreadParams(policy, method, object.params, prompts);
    }
    if (method === "turn/start" && isObject(object.params)) {
      const params: JsonObject = { ...object.params };
      const threadId = typeof params.threadId === "string" ? params.threadId : null;
      const repoCwd = threadId !== null ? prompts.repoThreadCwd(threadId) : null;
      const isRepo = repoCwd !== null;
      // An Ask thread keeps the folder and sandbox it was started with: a turn's `sandboxPolicy`
      // would hold for the turns after it.
      const isAsk = threadId !== null && prompts.scratchFolderOf(threadId) !== null;
      if (prompts.isBridge() || isRepo || isAsk) {
        for (const field of policy.pinnedTurnFields) delete params[field];
      }
      // A repository turn's sandbox is written on every turn, never left to the thread: a turn's
      // `sandboxPolicy` holds for the turns after it. Full Access only for a turn from the page
      // (never a messenger bridge's) on a writable checkout whose grant still stands; otherwise the sandbox
      // `workspace-write` gives the thread, from the user's own configuration (network on unless the
      // air gap is), read-only in a read-only checkout.
      if (threadId !== null && repoCwd !== null) {
        const readOnly = prompts.repoCheckout(repoCwd) === true;
        params.sandboxPolicy =
          !readOnly && !prompts.isBridge() && prompts.repoThreadFullAccess(threadId)
            ? { type: "dangerFullAccess" }
            : turnSandboxPolicy(prompts.workspaceSandbox?.(threadId) ?? NO_WORKSPACE_EXTRAS, readOnly);
      }
      object.params = params;
    }
    // The picked permissions for the turns a thread's waiting messages start, and nothing else: every other
    // setting is chosen with a turn. A thread with a pinned sandbox keeps it, as its `turn/start` does.
    if (method === "thread/settings/update" && isObject(object.params)) {
      const { threadId, permissions } = object.params;
      const pinned = prompts.isBridge() || (typeof threadId === "string" && (prompts.repoThreadCwd(threadId) !== null || prompts.scratchFolderOf(threadId) !== null));
      object.params = { threadId, ...(permissions === undefined || pinned ? {} : { permissions }) };
    }
    if (method === policy.importRequest) {
      object.params = vetImportParams(policy, isObject(object.params) ? object.params : {}, prompts.airgappedOn(null));
    }
    return object;
  }
  if (method !== undefined) {
    if (policy.allowedNotifications.has(method)) return object;
    throw new Error(`the Ragon UI does not send the notification ${method}`);
  }
  if (key !== undefined && ("result" in object || "error" in object)) {
    if (!pending.delete(key)) throw new Error(`no server request ${key} is waiting for an answer`);
    return object;
  }
  throw new Error("not a request, a notification or an answer");
}
