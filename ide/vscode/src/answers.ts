// What an answer to each request of a `ragon app-server` child looks like: one table, read by one
// function (`judge`), the last step before the child gets the answer (waiting.ts, policy.ts).
//
// The server reads an answer by the method of its request and drops the fields it does not know, so a
// word of refusal beside a grant would still grant. An answer therefore passes only when it is, whole,
// one of the forms its own method takes: a refusal, which always may be given, or a positive answer to
// the very request its card showed, that the request offers. Anything else is refused.
//
// Which requests are understood whole is held to ragon-rs/web/vectors/approval-scope.json, as the
// panel's cards are.

import path from "node:path";
import { isDeepStrictEqual } from "node:util";
import { shownChanges, type ShownChange } from "../../../desktop/shared/shown-changes";

type Json = Record<string, unknown>;
const isObject = (value: unknown): value is Json => typeof value === "object" && value !== null && !Array.isArray(value);
const absent = (value: unknown): value is null | undefined => value === null || value === undefined;
const named = (value: unknown): value is string => typeof value === "string" && value.trim() !== "";
const textOrNone = (value: unknown): boolean => absent(value) || typeof value === "string";
/** Whether a part of a request has only these fields; one that is null says nothing. */
const only = (value: Json, known: readonly string[]): boolean => Object.entries(value).every(([key, entry]) => known.includes(key) || absent(entry));
/** Whether an answer has no field but these, not even an empty one. */
const holds = (value: Json, fields: readonly string[]): boolean => Object.entries(value).every(([key, entry]) => fields.includes(key) || entry === undefined);

export const FILE_CHANGE = "item/fileChange/requestApproval";

/** What the item of a request said when the request came: its command, or its files and whether the host can name each of them. */
export type Evidence = { command: string } | { changes: ShownChange[]; resolved: boolean };

/** A request as it waits, as far as an answer is held to it. */
export interface Asked {
  arrival: string;
  method: string;
  params: unknown;
  /** Null once a later message said otherwise; undefined when it was not known, or could not be read. */
  evidence: Evidence | null | undefined;
  /** The folder of its thread; null when the server never named it. */
  folder: string | null;
  /** Its paths are Windows paths. */
  windows: boolean;
  /** The server does not wait for it any more. */
  over: boolean;
}

/** Why an answer is not sent, by the text the user gets; null when it is. */
export type Refused = "approvalReplaced" | "approvalUnshown" | "approvalNotOffered" | null;

// A path of a Windows request, whole. What does not match names no file that is known, whatever is wrong with it:
//
//   path    = start {sep} [parts]         one that says itself where it starts
//           | parts | sep [parts]         from the folder of the thread, or the root that folder is under
//           | drive ":" parts             the same, only when that folder is on the same drive
//   start   = drive ":" sep | sep sep server sep share (sep | end)
//   parts   = part { sep {sep} part } {sep}
//   part    = "." | ".." | name
//   server  = host ["."] [web]
//   host    = a word without ",", and no "." in front or beside another
//   web     = "@SSL" ["@" port] | "@" port     a web folder (WebDAV); port: 1 to 65535
//   share   = a word; on a server without web of at most 80, without [ ] + = ; , and none of the shares that are no files
//   name    = a word that is not a device
//   word    = 1 to 255 characters, none of < > : " / \ | ? *, no control character or half a character,
//             no "." or space at the end
//   drive   = A to Z, a to z              sep = "\" | "/"
//
// Each part is read as it is written, before any step back could take it out of the path. Only what cannot be a
// name is refused. The first "@" of a server with "SSL", a number or nothing behind it begins web, which must be whole.
// Names: "Naming Files, Paths, and Namespaces" of the Windows documentation; servers: "Naming conventions in Active
// Directory" (NetBIOS computer names), DavGetHTTPFromUNCPath; shares: MS-FSCC "Share name", MS-DTYP "UNC".

/** What Windows opens as a device in every folder, also with an ending or with spaces before it. No server or share is one. */
const DEVICE = /^(?:con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³]|conin\$|conout\$) *(?:\.|$)/i;
const isWord = (name: string): boolean => name.length <= 255 && /^[^\x00-\x1f<>:"/\\|?*\p{Cs}]*[^\x00-\x1f<>:"/\\|?*\p{Cs}. ]$/u.test(name);
const isName = (name: string): boolean => isWord(name) && !DEVICE.test(name);
/** `pipe`, `mailslot` and `IPC$` lead to other programs, not to files. */
const isFileShare = (name: string): boolean => name.length <= 80 && !/[[\]+=;,]|^(?:pipe|mailslot|ipc\$)$/i.test(name);

function isServerAndShare(server: string, share: string): boolean {
  const at = server.search(/@(?:SSL|\d*)\.?(?:@|$)/i);
  const host = (at < 0 ? server : server.slice(0, at)).replace(/\.$/, "");
  if (!isWord(host) || /,|^\.|\.\./.test(host) || !isWord(share)) return false;
  if (at < 0) return isFileShare(share);
  const web = /^(?:@SSL)?(?:@(\d{1,5}))?$/i.exec(server.slice(at));
  return web !== null && (web[1] === undefined || (Number(web[1]) >= 1 && Number(web[1]) <= 65535));
}
const areParts = (parts: string): boolean => parts.split(/[\\/]+/).every((part) => part === "" || part === "." || part === ".." || isName(part));

/** Whether a Windows path says itself where it starts, at the root of a drive or on a share, and is one as a whole. */
function isWhole(file: string): boolean {
  const start = /^(?:[A-Za-z]:[\\/]|[\\/]{2}([^\\/]+)[\\/]([^\\/]+)(?:[\\/]|$))/.exec(file);
  if (!start) return false;
  const [root, server, share] = start;
  return (server === undefined || isServerAndShare(server, share)) && areParts(file.slice(root.length));
}

/** The one Windows file a path names. Node's own reading is no test for it: it finds a path without its drive by the folder of the process, and takes any text for a server and a share. */
function windowsFile(file: string, folder: string | null): string | null {
  if (isWhole(file)) return path.win32.resolve(file);
  if (folder === null || !isWhole(folder)) return null;
  const drive = /^[A-Za-z]:/.exec(file)?.[0] ?? "";
  const parts = file.slice(drive.length);
  // `C:a.txt` starts in a folder of that drive; only the thread's own is known. `C:` alone is read in two ways.
  if (drive && (parts === "" || drive.toLowerCase() !== folder.slice(0, 2).toLowerCase())) return null;
  // Two separators in front are the start of a share, which was no whole one.
  return !/^[\\/]{2}/.test(parts) && areParts(parts) ? path.win32.resolve(folder, file) : null;
}

/** The one file (or folder) a path of a request names, from the folder of its thread; null when that is not certain. */
export function fileNamed(file: string, folder: string | null, windows: boolean): string | null {
  if (file === "" || file.includes("\0")) return null;
  if (windows) return windowsFile(file, folder);
  if (path.posix.isAbsolute(file)) return path.posix.resolve(file);
  return folder !== null && path.posix.isAbsolute(folder) ? path.posix.resolve(folder, file) : null;
}

/** Whether the host can name every file of a list. */
export function resolvesAll(changes: readonly ShownChange[], folder: string | null, windows: boolean): boolean {
  return changes.every((change) => [change.path, change.kind.move_path ?? change.path].every((file) => fileNamed(file, folder, windows) !== null));
}

/** The answers a file change takes (`FileChangeApprovalDecision`): the two that allow something, and the refusals. */
export const APPROVING = ["accept", "acceptForSession"];
export const REFUSING = ["decline", "cancel"];

const COMMON = ["threadId", "turnId", "itemId", "startedAtMs", "reason"];
const LEGACY = ["conversationId", "callId", "reason"];

/** Whether the folder a request wants to write in, if any, is one the host can name. */
const knownRoot = (root: unknown, folder: string | null, windows: boolean): boolean =>
  absent(root) || (named(root) && fileNamed(root, folder, windows) !== null);

/** Whether every field of a file change request is known and can be read. `folder`: its thread's. */
export function wholeFileRequest(params: Json, folder: string | null, windows: boolean): boolean {
  return only(params, [...COMMON, "grantRoot", "availableDecisions"]) && textOrNone(params.reason) && knownRoot(params.grantRoot, folder, windows);
}

/**
 * The approving answers a file change request offers by its own list. A request without a list is an older
 * server's, which takes each. A list with a member that is not known offers none: what it means is not known either.
 */
export function offeredFileAnswers(list: unknown): readonly string[] {
  if (absent(list)) return APPROVING;
  if (!Array.isArray(list) || !list.every((answer) => [...APPROVING, ...REFUSING].includes(answer))) return [];
  return APPROVING.filter((answer) => list.includes(answer));
}

/** The places the server has a name for, in the words the cards give them (desktop/ui/src/approval-scope.ts). */
const SPECIAL: Record<string, string> = {
  root: "the whole disk",
  minimal: "the system's own files",
  project_roots: "the project's folders",
  tmpdir: "the temporary folder ($TMPDIR)",
  slash_tmp: "/tmp",
};

function knownPlace(place: unknown): boolean {
  if (!isObject(place)) return false;
  if (place.type === "path") return only(place, ["type", "path"]) && typeof place.path === "string" && place.path !== "";
  if (place.type === "glob_pattern") return only(place, ["type", "pattern"]) && typeof place.pattern === "string" && place.pattern !== "";
  if (place.type !== "special" || !only(place, ["type", "value"]) || !isObject(place.value)) return false;
  const { kind, subpath } = place.value;
  return only(place.value, ["kind", "subpath"]) && Object.hasOwn(SPECIAL, kind as string) && (absent(subpath) || (kind === "project_roots" && typeof subpath === "string"));
}

/** A line as the cards write it, every unseen character spelled out (`plainLine` of desktop/ui/src/approvals.ts). */
const UNSEEN = /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/g;
const plainLine = (value: string): string =>
  value.replace(UNSEEN, (char) => (char === "\n" ? "\\n" : char === "\t" ? "\\t" : `\\u{${char.charCodeAt(0).toString(16)}}`));
/** Characters that a font draws as nothing and `plainLine` leaves. */
const DRAWN_AS_NOTHING = /[\p{Cf}\p{Cc}\u034f\u115f\u1160\u17b4\u17b5\u180b-\u180f\u3164\uffa0\ufe00-\ufe0f]/gu;
/** What an eye reads of a text: blanks alike, nothing for what is not drawn, one form of an accented letter. */
const reading = (text: string): string => text.replace(DRAWN_AS_NOTHING, "").replace(/[\s\p{Z}]+/gu, " ").trim().normalize("NFC");

/** A known place as the protocol names it, and what a card's words for it read as. */
function placeRead(place: Json): [key: string, glance: string] {
  if (place.type === "path") return [JSON.stringify(["path", place.path]), reading(plainLine(place.path as string))];
  if (place.type === "glob_pattern") return [JSON.stringify(["glob_pattern", place.pattern]), reading(`${plainLine(place.pattern as string)} (pattern)`)];
  const { kind, subpath } = place.value as Json;
  const words = absent(subpath) ? SPECIAL[kind as string] : `${SPECIAL[kind as string]}, ${plainLine(subpath as string)}`;
  return [JSON.stringify(["special", kind, absent(subpath) ? null : subpath]), reading(words)];
}

/** Whether no two different places of a known file permission read the same (tracker #4062). */
function placesReadApart(fileSystem: Json): boolean {
  const paths = [fileSystem.read, fileSystem.write].flatMap((list) => (Array.isArray(list) ? list : [])).map((path) => ({ type: "path", path }));
  const entries = Array.isArray(fileSystem.entries) ? fileSystem.entries.map((entry) => (entry as Json).path as Json) : [];
  const read = new Map<string, string>();
  for (const [key, glance] of [...paths, ...entries].map(placeRead)) {
    if ((read.get(glance) ?? key) !== key) return false;
    read.set(glance, key);
  }
  return true;
}

/** Whether a permission profile (`additionalPermissions`, `permissions`) is understood whole. */
function knownPermissions(profile: unknown): boolean {
  if (absent(profile)) return true;
  if (!isObject(profile) || !only(profile, ["network", "fileSystem"])) return false;
  const { network, fileSystem } = profile;
  if (!absent(network) && !(isObject(network) && only(network, ["enabled"]) && (absent(network.enabled) || typeof network.enabled === "boolean"))) return false;
  if (absent(fileSystem)) return true;
  if (!isObject(fileSystem) || !only(fileSystem, ["read", "write", "entries", "globScanMaxDepth"])) return false;
  const { entries, globScanMaxDepth } = fileSystem;
  return [fileSystem.read, fileSystem.write].every((list) => absent(list) || (Array.isArray(list) && list.every((file) => typeof file === "string" && file !== ""))) &&
    (absent(globScanMaxDepth) || typeof globScanMaxDepth === "number") &&
    (absent(entries) || (Array.isArray(entries) && entries.every((entry) =>
      isObject(entry) && only(entry, ["path", "access"]) && ["read", "write", "deny"].includes(entry.access as string) && knownPlace(entry.path)))) &&
    placesReadApart(fileSystem);
}

const COMMAND_FIELDS = [
  ...COMMON, "kind", "approvalId", "environmentId", "networkApprovalContext", "command", "cwd", "additionalPermissions",
  "commandActions", "proposedExecpolicyAmendment", "proposedNetworkPolicyAmendments", "availableDecisions",
];

function wholeCommandRequest(params: Json, { evidence }: Asked): boolean {
  const { kind, networkApprovalContext: network, availableDecisions } = params;
  if (!only(params, COMMAND_FIELDS) || !["reason", "command", "cwd", "environmentId"].every((field) => textOrNone(params[field]))) return false;
  if (!absent(kind) && kind !== "command" && kind !== "writeStdin") return false;
  // One listed answer that cannot be read makes the whole list unread: no approval is taken from it (tracker #4062).
  if (!absent(availableDecisions) && !(Array.isArray(availableDecisions) && availableDecisions.every(knownAnswer))) return false;
  if (!absent(network) && !(isObject(network) && only(network, ["host", "protocol"]) && named(network.host) &&
    ["http", "https", "socks5Tcp", "socks5Udp"].includes(network.protocol as string))) return false;
  const command = params.command || (evidence && "command" in evidence ? evidence.command : null);
  return knownPermissions(params.additionalPermissions) && (named(command) || !absent(network));
}

/** Whether a decision that keeps a rule is one the server can read whole. */
function knownRule(decision: unknown): boolean {
  if (!isObject(decision) || Object.keys(decision).length !== 1) return false;
  const { acceptWithExecpolicyAmendment: prefix, applyNetworkPolicyAmendment: host } = decision;
  if (isObject(prefix)) {
    const words = prefix.execpolicy_amendment;
    return holds(prefix, ["execpolicy_amendment"]) && Array.isArray(words) && words.length > 0 && words.every((word) => typeof word === "string");
  }
  const rule = isObject(host) && holds(host, ["network_policy_amendment"]) ? host.network_policy_amendment : null;
  return isObject(rule) && holds(rule, ["host", "action"]) && named(rule.host) && (rule.action === "allow" || rule.action === "deny");
}

/**
 * Whether an answer saves a rule that lets a host through: any host rule that does not say `deny`. The server knows
 * the rule by one name in the answers of today and by another in the older ones. `allows_host` in
 * `ragon-rs/web/src/approvals.rs` is held to the same cases (`hosts` of `approval-answers.json`).
 */
export function allowsHost(answer: unknown): boolean {
  const decision = isObject(answer) ? answer.decision : null;
  if (!isObject(decision)) return false;
  return [decision.applyNetworkPolicyAmendment, decision.network_policy_amendment].some((rule) => {
    if (rule === undefined) return false;
    const inner = isObject(rule) ? rule.network_policy_amendment : null;
    return !isObject(inner) || inner.action !== "deny";
  });
}

/** Whether a command request's listed answer is one the panel can read: a plain answer or a rule it knows. */
const knownAnswer = (answer: unknown): boolean => [...APPROVING, ...REFUSING].includes(answer as string) || knownRule(answer);

/** A listed decision without the empty fields the panel leaves out of its answer. */
function bare(value: unknown): unknown {
  return isObject(value) ? Object.fromEntries(Object.entries(value).filter(([, entry]) => !absent(entry)).map(([key, entry]) => [key, bare(entry)])) : value;
}

/** Whether a command request offers this approving decision: by its own list, or, without one, each plain one and the rules it proposes. */
function offersCommand(params: Json, decision: unknown): boolean {
  if (!APPROVING.includes(decision as string) && !knownRule(decision)) return false;
  const proposed = Array.isArray(params.proposedNetworkPolicyAmendments) ? (params.proposedNetworkPolicyAmendments as unknown[]) : [];
  const offered = Array.isArray(params.availableDecisions) ? (params.availableDecisions as unknown[]) : [
    ...APPROVING,
    { acceptWithExecpolicyAmendment: { execpolicy_amendment: params.proposedExecpolicyAmendment } },
    ...proposed.map((rule) => ({ applyNetworkPolicyAmendment: { network_policy_amendment: rule } })),
  ];
  return offered.some((entry) => isDeepStrictEqual(bare(entry), decision));
}

/** The files of the older request, as the newer one lists them; null when an entry cannot be read. */
function olderChanges(files: unknown): ShownChange[] | null {
  if (!isObject(files)) return null;
  return shownChanges(Object.entries(files).map(([file, change]) => {
    if (!isObject(change)) return null;
    const { content, unified_diff, ...kind } = change;
    const [diff, other] = change.type === "update" ? [unified_diff, content] : [content, unified_diff];
    return absent(other) ? { path: file, kind, diff } : null;
  }), "with texts");
}

const texts = (value: unknown): value is string[] => Array.isArray(value) && value.every((entry) => typeof entry === "string");
/** One part of a tool's answer: its type and the one field that goes with it. */
const PART: Record<string, string> = { inputText: "text", inputImage: "imageUrl", inputAudio: "audioUrl" };

interface Form {
  /** The fields its answer has in the protocol. */
  fields: readonly string[];
  /** Whether the answer refuses and does nothing else. */
  refuses(result: Json): boolean;
  /** For an approval: whether the request is understood whole, so that a card can have shown it. */
  whole?(params: Json, asked: Asked): boolean;
  /** Whether it is a positive answer the request offers. */
  offers(result: Json, params: Json): boolean;
}

const decides = (whole: Form["whole"], offers: (params: Json, decision: unknown) => boolean): Form => ({
  fields: ["decision"],
  refuses: ({ decision }) => REFUSING.includes(decision as string),
  whole,
  offers: ({ decision }, params) => offers(params, decision),
});

const decidesOlder = (whole: Form["whole"]): Form => ({
  fields: ["decision"],
  refuses: ({ decision }) => decision === "abort" ||
    (isObject(decision) && holds(decision, ["denied"]) && isObject(decision.denied) && holds(decision.denied, ["rejection"]) && typeof decision.denied.rejection === "string"),
  whole,
  offers: ({ decision }) => decision === "approved" || decision === "approved_for_session",
});

/** The answers by the method of their request. A method that is not here takes only an error. */
const FORMS = new Map<string, Form>([
  ["item/commandExecution/requestApproval", decides(wholeCommandRequest, offersCommand)],
  [FILE_CHANGE, decides(
    (params, { evidence, folder, windows }) => wholeFileRequest(params, folder, windows) && (evidence === null || (evidence !== undefined && "changes" in evidence && evidence.resolved)),
    (params, decision) => offeredFileAnswers(params.availableDecisions).includes(decision as string),
  )],
  ["item/permissions/requestApproval", {
    fields: ["permissions", "scope"],
    // The empty profile: what the card's Deny sends.
    refuses: ({ permissions, scope }) => isObject(permissions) && holds(permissions, []) && (scope === undefined || scope === "turn"),
    whole: (params) => only(params, [...COMMON, "environmentId", "cwd", "permissions"]) &&
      ["reason", "environmentId", "cwd"].every((field) => textOrNone(params[field])) && isObject(params.permissions) && knownPermissions(params.permissions),
    // The card grants for the turn, each part as it was asked for.
    offers: ({ permissions, scope }, { permissions: wanted }) => scope === "turn" && isObject(permissions) && isObject(wanted) &&
      Object.entries(permissions).every(([part, value]) => !absent(value) && Object.hasOwn(wanted, part) && isDeepStrictEqual(value, wanted[part])),
  }],
  ["execCommandApproval", decidesOlder((params) =>
    only(params, [...LEGACY, "approvalId", "command", "cwd", "parsedCmd"]) && textOrNone(params.reason) && textOrNone(params.cwd) &&
    texts(params.command) && named(params.command.join(" ")))],
  ["applyPatchApproval", decidesOlder((params, { folder, windows }) => {
    const changes = olderChanges(params.fileChanges);
    return only(params, [...LEGACY, "fileChanges", "grantRoot"]) && textOrNone(params.reason) && knownRoot(params.grantRoot, folder, windows) &&
      changes !== null && resolvesAll(changes, folder, windows);
  })],
  ["mcpServer/elicitation/request", {
    fields: ["action", "content", "_meta"],
    refuses: ({ action, content, _meta }) => REFUSING.includes(action as string) && absent(content) && absent(_meta),
    // `_meta` can ask to keep an answer for later, which no card shows. A form is filled in with the fields it has, a link with none.
    offers: ({ action, content, _meta }, { mode, requestedSchema }) => {
      if (action !== "accept" || !absent(_meta) || !(absent(content) || isObject(content))) return false;
      if (mode === "url") return holds(content ?? {}, []);
      const fields = isObject(requestedSchema) && isObject(requestedSchema.properties) ? Object.keys(requestedSchema.properties) : [];
      return ["form", "openai/form", "openaiForm"].includes(mode as string) && holds(content ?? {}, fields);
    },
  }],
  ["item/tool/requestUserInput", {
    fields: ["answers"],
    refuses: () => false,
    offers: ({ answers }, { questions }) => {
      const asked = Array.isArray(questions) ? questions.map((question) => (isObject(question) ? question.id : null)) : [];
      return isObject(answers) && Object.entries(answers).every(([id, answer]) => asked.includes(id) && isObject(answer) && holds(answer, ["answers"]) && texts(answer.answers));
    },
  }],
  ["item/tool/call", {
    fields: ["contentItems", "success"],
    refuses: () => false,
    offers: ({ contentItems, success }) => typeof success === "boolean" && Array.isArray(contentItems) && contentItems.every((part) =>
      isObject(part) && Object.hasOwn(PART, part.type as string) && holds(part, ["type", PART[part.type as string]]) && typeof part[PART[part.type as string]] === "string"),
  }],
  ["currentTime/read", {
    fields: ["currentTimeAt"],
    refuses: () => false,
    offers: ({ currentTimeAt }) => Number.isSafeInteger(currentTimeAt),
  }],
]);

/** Whether an error is one, and nothing else: it refuses whatever was asked. */
function isError(error: unknown): boolean {
  return isObject(error) && holds(error, ["code", "message", "data"]) && Number.isInteger(error.code) && typeof error.message === "string";
}

/** Whether what a card showed is this request, as it still stands. */
function sameRequest(asked: Asked, form: Form | undefined, seen: unknown): boolean {
  if (asked.over || !isObject(seen) || seen.arrival !== asked.arrival) return false;
  // A question or a tool call has nothing to approve: its value is enough, but what is said beside it has to be true.
  if ((form?.whole || "method" in seen) && seen.method !== asked.method) return false;
  return !(form?.whole || "params" in seen) || isDeepStrictEqual(seen.params, asked.params);
}

/** Whether what a card showed of the request's item is what the item said. */
function sameItem({ method, params, evidence }: Asked, seen: Json): boolean {
  const item = isObject(seen.item) ? seen.item : null;
  if (method === FILE_CHANGE) {
    const shown = item && shownChanges(item.changes, "without texts");
    return isDeepStrictEqual(shown, evidence && "changes" in evidence ? evidence.changes : undefined);
  }
  if (method !== "item/commandExecution/requestApproval") return true;
  const said = (isObject(params) && params.command) || (evidence && "command" in evidence ? evidence.command : null);
  // Without a command in the request, the card had it from the item, or asked about the host alone.
  if (item && "command" in item) return item.command === said;
  return isObject(params) && (named(params.command) || !absent(params.networkApprovalContext));
}

/**
 * Whether an answer may go to the request that waits: null, or why not. `answer` is the whole frame for the
 * child, `seen` what its card says it showed. Asked last, whatever is switched on in the editor.
 */
export function judge(asked: Asked, answer: Json, seen: unknown): Refused {
  const failed = answer.error !== undefined;
  if (!holds(answer, ["id", failed ? "error" : "result"])) return "approvalNotOffered";
  if (failed) return isError(answer.error) ? null : "approvalNotOffered";
  const form = FORMS.get(asked.method);
  const result = isObject(answer.result) && form && holds(answer.result, form.fields) ? answer.result : null;
  if (result && form?.refuses(result)) return null;
  if (!sameRequest(asked, form, seen)) return "approvalReplaced";
  const params = isObject(asked.params) ? asked.params : {};
  if (form?.whole && !form.whole(params, asked)) return "approvalUnshown";
  if (!sameItem(asked, seen as Json)) return "approvalReplaced";
  return result && form?.offers(result, params) ? null : "approvalNotOffered";
}
