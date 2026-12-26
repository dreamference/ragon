// What an approval request asks for, as lines of text: one place for every card that offers Approve
// (the Work window, a thread of another device, an SSH project; the phone page's phone.js is the same
// list in its own words of code, and both are held to ragon-rs/web/vectors/approval-scope.json).
// It is an allow-list: a field that is not known here, or whose value cannot be put into words, is
// named in `unshown`, and a card with anything in `unshown` offers no Approve. `mayAnswer` is the one
// decision made from it: every button, the Enter key and every sender ask it. Pure: no DOM.

import { commandChoices } from "./approvals";

type Json = Record<string, unknown>;
const isObject = (value: unknown): value is Json => typeof value === "object" && value !== null && !Array.isArray(value);
const absent = (value: unknown): boolean => value === null || value === undefined;

export interface ScopeLine {
  label: string;
  value: string;
}

export interface ApprovalScope {
  /** The command as it would run; empty when the request has none (a network request). */
  command: string;
  reason: string;
  lines: ScopeLine[];
  /** The fields the card cannot show. Not empty: no Approve. */
  unshown: string[];
}

/** Fields that name the request or its answers, and ask for nothing themselves. */
const COMMON = ["threadId", "turnId", "itemId", "startedAtMs", "reason"];
const LEGACY = ["conversationId", "callId", "reason"];
const KNOWN: Record<string, readonly string[]> = {
  "item/commandExecution/requestApproval": [
    ...COMMON, "kind", "approvalId", "environmentId", "networkApprovalContext", "command", "cwd", "additionalPermissions",
    // `commandActions` is the server's reading of `command`; the rest are the answers offered.
    "commandActions", "proposedExecpolicyAmendment", "proposedNetworkPolicyAmendments", "availableDecisions",
  ],
  // `availableDecisions` is no field of this request yet; the plain card reads it when it comes.
  "item/fileChange/requestApproval": [...COMMON, "grantRoot", "availableDecisions"],
  "item/permissions/requestApproval": [...COMMON, "environmentId", "cwd", "permissions"],
  execCommandApproval: [...LEGACY, "approvalId", "command", "cwd", "parsedCmd"],
  applyPatchApproval: [...LEGACY, "fileChanges", "grantRoot"],
};

/** Characters that are not seen, or that reorder the text around them. */
const UNSEEN = /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/g;
const escaped = (char: string): string => (char === "\n" ? "\\n" : char === "\t" ? "\\t" : `\\u{${char.charCodeAt(0).toString(16)}}`);

/** A value on one line, with every unseen character written out. */
export const plainLine = (value: string): string => value.replace(UNSEEN, escaped);
/** A text that keeps its own lines, with every other unseen character written out. */
export const plainText = (value: string): string => value.replace(UNSEEN, (char) => (char === "\n" || char === "\t" ? char : escaped(char)));

const SPECIAL: Record<string, string> = {
  root: "the whole disk",
  minimal: "the system's own files",
  project_roots: "the project's folders",
  tmpdir: "the temporary folder ($TMPDIR)",
  slash_tmp: "/tmp",
};
const ACCESS: Record<string, string> = { read: "May read", write: "May write", deny: "May not open" };
const PROTOCOL = ["http", "https", "socks5Tcp", "socks5Udp"];

const onlyKeys = (value: Json, known: readonly string[]): boolean => Object.entries(value).every(([key, entry]) => known.includes(key) || absent(entry));
const keysIn = (value: Json, known: readonly string[], at: string, unshown: string[]) => {
  for (const [key, entry] of Object.entries(value)) if (!known.includes(key) && !absent(entry)) unshown.push(at + key);
};

/** A place a file permission names, in words; null for one that cannot be. */
function place(path: unknown): string | null {
  if (!isObject(path)) return null;
  if (path.type === "path" && typeof path.path === "string" && path.path && onlyKeys(path, ["type", "path"])) return plainLine(path.path);
  if (path.type === "glob_pattern" && typeof path.pattern === "string" && path.pattern && onlyKeys(path, ["type", "pattern"])) return `${plainLine(path.pattern)} (pattern)`;
  if (path.type !== "special" || !isObject(path.value) || !onlyKeys(path, ["type", "value"])) return null;
  const { kind, subpath, ...rest } = path.value;
  if (typeof kind !== "string" || !Object.hasOwn(SPECIAL, kind) || Object.values(rest).some((value) => !absent(value))) return null;
  if (absent(subpath)) return SPECIAL[kind];
  return kind === "project_roots" && typeof subpath === "string" ? `${SPECIAL[kind]}, ${plainLine(subpath)}` : null;
}

/** The lines of a permission profile (`additionalPermissions`, `permissions`). */
function permissionLines(profile: unknown, at: string, unshown: string[]): ScopeLine[] {
  if (absent(profile)) return [];
  if (!isObject(profile)) {
    unshown.push(at);
    return [];
  }
  const lines: ScopeLine[] = [];
  keysIn(profile, ["network", "fileSystem"], `${at}.`, unshown);
  const { network, fileSystem } = profile;
  if (isObject(network)) {
    keysIn(network, ["enabled"], `${at}.network.`, unshown);
    if (typeof network.enabled === "boolean") lines.push({ label: "Network access", value: network.enabled ? "on, to any host" : "off" });
    else if (!absent(network.enabled)) unshown.push(`${at}.network.enabled`);
  } else if (!absent(network)) unshown.push(`${at}.network`);
  if (isObject(fileSystem)) {
    const files = `${at}.fileSystem.`;
    keysIn(fileSystem, ["read", "write", "entries", "globScanMaxDepth"], files, unshown);
    // The same place can come in `entries` and in the older lists: it is said once.
    const places: Record<string, string[]> = { read: [], write: [], deny: [] };
    const add = (access: string, name: string) => { if (!places[access].includes(name)) places[access].push(name); };
    for (const access of ["read", "write"]) {
      const list = fileSystem[access];
      if (absent(list)) continue;
      if (Array.isArray(list) && list.every((entry) => typeof entry === "string" && entry)) for (const entry of list as string[]) add(access, plainLine(entry));
      else unshown.push(files + access);
    }
    if (Array.isArray(fileSystem.entries)) {
      for (const entry of fileSystem.entries) {
        const name = isObject(entry) && Object.keys(entry).every((key) => key === "path" || key === "access" || absent(entry[key])) ? place(entry.path) : null;
        const access = isObject(entry) && typeof entry.access === "string" && Object.hasOwn(ACCESS, entry.access) ? entry.access : null;
        if (name && access) add(access, name);
        else if (!unshown.includes(`${files}entries`)) unshown.push(`${files}entries`);
      }
    } else if (!absent(fileSystem.entries)) unshown.push(`${files}entries`);
    for (const access of ["read", "write", "deny"]) if (places[access].length) lines.push({ label: ACCESS[access], value: places[access].join("\n") });
    if (typeof fileSystem.globScanMaxDepth === "number") lines.push({ label: "Patterns reach", value: `${fileSystem.globScanMaxDepth} folders deep` });
    else if (!absent(fileSystem.globScanMaxDepth)) unshown.push(`${files}globScanMaxDepth`);
  } else if (!absent(fileSystem)) unshown.push(`${at}.fileSystem`);
  return lines;
}

/** What the card knows of the item a request is about (`itemId`): a request names it and leaves this out. */
export interface AskedItem {
  command?: string;
  /** The files of a change, one line each; none, or not given: the card does not know them. */
  files?: readonly string[];
}

/** The item a request is about, from the turns a window holds. */
export function askedItem(turns: readonly { items: readonly unknown[] }[], params: unknown): AskedItem {
  const id = isObject(params) ? params.itemId : null;
  for (const turn of turns) {
    for (const item of turn.items) {
      if (typeof id !== "string" || !isObject(item) || item.id !== id) continue;
      if (item.type === "commandExecution" && typeof item.command === "string") return { command: item.command, files: [] };
      if (item.type === "fileChange") return { files: changeLines(item.changes) };
    }
  }
  return { files: [] };
}

/**
 * Everything the request asks for. A command request with neither a command nor a host, and a change
 * whose files the card should know and does not, are not shown whole.
 */
export function approvalScope(method: string, params: unknown, item: AskedItem = {}): ApprovalScope {
  const p = isObject(params) ? params : {};
  const unshown: string[] = [];
  const lines: ScopeLine[] = [];
  if (!Object.hasOwn(KNOWN, method)) return { command: "", reason: "", lines, unshown: [method] };
  keysIn(p, KNOWN[method], "", unshown);
  const text = (key: string): string => {
    if (typeof p[key] === "string") return p[key];
    if (!absent(p[key])) unshown.push(key);
    return "";
  };
  const line = (label: string, value: string) => { if (value) lines.push({ label, value: plainLine(value) }); };
  if (KNOWN[method].includes("availableDecisions") && !absent(p.availableDecisions) && !Array.isArray(p.availableDecisions)) unshown.push("availableDecisions");
  const reason = plainText(text("reason"));
  const legacy = method === "execCommandApproval";
  let command = "";
  if (legacy || method === "item/commandExecution/requestApproval") {
    if (!legacy) command = text("command") || (item.command ?? "");
    else if (Array.isArray(p.command) && p.command.every((word) => typeof word === "string")) command = p.command.join(" ");
    if (p.kind === "writeStdin") lines.push({ label: "Kind", value: "input for a program that is already running" });
    else if (!absent(p.kind) && p.kind !== "command") unshown.push("kind");
  }
  if (method !== "item/fileChange/requestApproval" && method !== "applyPatchApproval") line("In folder", text("cwd"));
  if (!legacy && method === "item/commandExecution/requestApproval") {
    const network = p.networkApprovalContext;
    if (isObject(network)) {
      keysIn(network, ["host", "protocol"], "networkApprovalContext.", unshown);
      if (typeof network.host === "string" && network.host.trim()) {
        const known = typeof network.protocol === "string" && PROTOCOL.includes(network.protocol);
        if (!known && !absent(network.protocol)) unshown.push("networkApprovalContext.protocol");
        line("Network host", network.host + (known ? ` (${network.protocol})` : ""));
      } else unshown.push("networkApprovalContext.host");
    } else if (!absent(network)) unshown.push("networkApprovalContext");
    lines.push(...permissionLines(p.additionalPermissions, "additionalPermissions", unshown));
    if (!command.trim() && !isObject(network)) unshown.push("command");
  }
  if (legacy && !command.trim()) unshown.push("command");
  if (method === "item/permissions/requestApproval") lines.push(...permissionLines(p.permissions, "permissions", unshown));
  if (method === "item/fileChange/requestApproval" || method === "applyPatchApproval") line("Write anywhere under, until this session ends", text("grantRoot"));
  if (method === "item/fileChange/requestApproval" && !item.files?.length) unshown.push("files");
  if (method === "applyPatchApproval") {
    const files = isObject(p.fileChanges) ? readable(Object.entries(p.fileChanges).map(([path, change]) => changeLine(path, change, ["content", "unified_diff"]))) : [];
    if (files.length) lines.push({ label: "Files", value: files.join("\n") });
    else unshown.push("fileChanges");
  }
  // "local" is the machine the card's own session runs on.
  if (p.environmentId !== "local" && KNOWN[method].includes("environmentId")) line("Environment", text("environmentId"));
  return { command: plainText(command), reason, lines, unshown };
}

const KINDS: Record<string, string> = { add: "Create", delete: "Delete", update: "Change" };

/** One changed file in words; empty when its path or any part of its operation is not understood. */
function changeLine(path: unknown, kind: unknown, body: readonly string[] = []): string {
  if (typeof path !== "string" || !path.trim() || !isObject(kind) || typeof kind.type !== "string" || !Object.hasOwn(KINDS, kind.type)) return "";
  // Only an update can also move the file.
  if (!onlyKeys(kind, ["type", ...body, ...(kind.type === "update" ? ["move_path"] : [])])) return "";
  const to = kind.move_path;
  if (absent(to)) return `${KINDS[kind.type]} ${plainLine(path)}`;
  return typeof to === "string" && to.trim() ? `Move ${plainLine(path)} to ${plainLine(to)}` : "";
}

/** A list with one line that could not be read says nothing: the rest would pass for the whole. */
const readable = (lines: string[]): string[] => (lines.includes("") ? [] : lines);

/** One line for each change of a `fileChange` item, with where a moved file goes; none when one of them cannot be read. */
export function changeLines(changes: unknown): string[] {
  if (!Array.isArray(changes)) return [];
  return readable(changes.map((change) => (isObject(change) && onlyKeys(change, ["path", "kind", "diff"]) ? changeLine(change.path, change.kind) : "")));
}

/** Whether a request's own list of answers has this one. A request without a list is an older server's, which takes each. */
export function permits(params: unknown, decision: string): boolean {
  const listed = isObject(params) ? params.availableDecisions : null;
  return absent(listed) || (Array.isArray(listed) && listed.includes(decision));
}

/**
 * Whether an answer from another device may be given to a waiting request, asked by the desktop app's
 * host; `may_answer` of ragon-rs/web/src/sync_live.rs is the same for the hub and the agent. `whole`:
 * the server sent all of the request; `shown`: the other device showed all of it. Both are held to
 * ragon-rs/web/vectors/remote-approval.json.
 */
export function mayAnswerFrom(params: unknown, decision: unknown, known: { whole: boolean; shown: boolean }): boolean {
  return decision === "decline" || (decision === "accept" && known.whole && known.shown && permits(params, decision));
}

/** What an answer to an approval request holds: a decision, or for `item/permissions` what is granted. */
export interface ApprovalAnswer {
  decision?: unknown;
  permissions?: unknown;
}

/** Whether an answer allows nothing. */
function refuses({ decision, permissions }: ApprovalAnswer): boolean {
  if (decision === undefined) return isObject(permissions) && Object.keys(permissions).length === 0;
  return decision === "decline" || decision === "cancel" || decision === "abort" || (isObject(decision) && Object.keys(decision).join() === "denied");
}

/** Whether a request takes this approving answer. */
function takes(method: string, params: unknown, { decision, permissions }: ApprovalAnswer): boolean {
  switch (method) {
    case "item/commandExecution/requestApproval":
      return commandChoices(params, false).some((choice) => JSON.stringify(choice.decision) === JSON.stringify(decision));
    case "item/fileChange/requestApproval":
      return (decision === "accept" || decision === "acceptForSession") && permits(params, decision);
    case "execCommandApproval":
    case "applyPatchApproval":
      return decision === "approved" || decision === "approved_for_session";
    case "item/permissions/requestApproval": {
      const asked = isObject(params) && isObject(params.permissions) ? params.permissions : {};
      return decision === undefined && isObject(permissions) && Object.entries(permissions).every(([key, value]) => JSON.stringify(value) === JSON.stringify(asked[key]));
    }
    default:
      return false;
  }
}

/** Whether a request is an approval, the kind `mayAnswer` decides about. */
export const isApproval = (method: string): boolean => Object.hasOwn(KNOWN, method);

/**
 * The one decision about an answer to an approval, asked by its button, by the Enter key and by what
 * sends it. A refusal is always possible. An answer that approves needs a request that is shown whole
 * and that takes this answer, and `complete`: that the other side is known to have sent all of it.
 */
export function mayAnswer(method: string, params: unknown, item: AskedItem, answer: ApprovalAnswer, complete = true): boolean {
  if (refuses(answer)) return true;
  return complete && approvalScope(method, params, item).unshown.length === 0 && takes(method, params, answer);
}
