// What an approval request asks for, as lines of text: one place for every card that offers Approve
// (the Work window, a thread of another device, an SSH project; the phone page's phone.js is the same
// list in its own words of code, and both are held to ragon-rs/web/vectors/approval-scope.json).
// It is an allow-list: a field that is not known here, or whose value cannot be put into words, is
// named in `unshown`, and a card with anything in `unshown` offers no Approve. `mayAnswer` is the one
// decision made from it: every button, the Enter key and every sender ask it.
// What a card shows and what its answer names are one value (`Seen`), kept by one follower of the
// connection (`Asked`): the request, and what its item said when it was asked. The server fixes what
// it will do before it asks, so a later message can only withdraw that; then only declining stays
// possible. The last component on this side checks an approval against its own follower. Pure: no DOM.

import { commandChoices, plainLine, UNSEEN, unseen } from "./approvals";

export { plainLine };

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

/** A text that keeps its own lines, with every other unseen character written out. */
export const plainText = (value: string): string => value.replace(UNSEEN, (char) => (char === "\n" || char === "\t" ? char : unseen(char)));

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

/** A place a file permission names: what it is, as the protocol has it, and its words; null for one that cannot be put into words. */
type Place = [key: string, words: string];
const aPath = (path: string): Place => [JSON.stringify(["path", path]), plainLine(path)];

function place(path: unknown): Place | null {
  if (!isObject(path)) return null;
  if (path.type === "path" && typeof path.path === "string" && path.path && onlyKeys(path, ["type", "path"])) return aPath(path.path);
  if (path.type === "glob_pattern" && typeof path.pattern === "string" && path.pattern && onlyKeys(path, ["type", "pattern"])) return [JSON.stringify(["glob_pattern", path.pattern]), `${plainLine(path.pattern)} (pattern)`];
  if (path.type !== "special" || !isObject(path.value) || !onlyKeys(path, ["type", "value"])) return null;
  const { kind, subpath, ...rest } = path.value;
  if (typeof kind !== "string" || !Object.hasOwn(SPECIAL, kind) || Object.values(rest).some((value) => !absent(value))) return null;
  const key = JSON.stringify(["special", kind, absent(subpath) ? null : subpath]);
  if (absent(subpath)) return [key, SPECIAL[kind]];
  return kind === "project_roots" && typeof subpath === "string" ? [key, `${SPECIAL[kind]}, ${plainLine(subpath)}`] : null;
}

/** Characters that a font draws as nothing and `plainLine` leaves. */
const DRAWN_AS_NOTHING = /[\p{Cf}\p{Cc}\u034f\u115f\u1160\u17b4\u17b5\u180b-\u180f\u3164\uffa0\ufe00-\ufe0f]/gu;

/** What an eye reads of a text: blanks alike, nothing for what is not drawn, one form of an accented letter. */
const reading = (text: string): string => text.replace(DRAWN_AS_NOTHING, "").replace(/[\s\p{Z}]+/gu, " ").trim().normalize("NFC");

/** The plain answers a request may list. */
const ANSWERS = ["accept", "acceptForSession", "decline", "cancel"];

/** The one field of an object that has no other; undefined when it has. */
const lone = (value: unknown, field: string): unknown => (isObject(value) && onlyKeys(value, [field]) ? value[field] : undefined);

/**
 * Whether one answer of a request's list is read whole: a plain answer, or for a command one of its
 * lasting rules. A list with one that is not takes Approve away: what is offered cannot be told.
 */
function answerRead(answer: unknown, command: boolean): boolean {
  if (typeof answer === "string") return ANSWERS.includes(answer);
  if (!command) return false;
  const words = lone(lone(answer, "acceptWithExecpolicyAmendment"), "execpolicy_amendment");
  if (Array.isArray(words)) return words.length > 0 && words.every((word) => typeof word === "string");
  const rule = lone(lone(answer, "applyNetworkPolicyAmendment"), "network_policy_amendment");
  return isObject(rule) && onlyKeys(rule, ["host", "action"]) && typeof rule.host === "string" && rule.host.trim() !== "" && (rule.action === "allow" || rule.action === "deny");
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
    const places: Record<string, Map<string, string>> = { read: new Map(), write: new Map(), deny: new Map() };
    const add = (access: string, [key, words]: Place) => { places[access].set(key, words); };
    for (const access of ["read", "write"]) {
      const list = fileSystem[access];
      if (absent(list)) continue;
      if (Array.isArray(list) && list.every((entry) => typeof entry === "string" && entry)) for (const entry of list as string[]) add(access, aPath(entry));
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
    // Two places that are not the same and read the same, whatever their access, cannot be told apart.
    const read = new Map<string, string>();
    for (const [key, words] of Object.values(places).flatMap((named) => [...named])) {
      const glance = reading(words);
      if ((read.get(glance) ?? key) !== key && !unshown.includes(`${at}.fileSystem`)) unshown.push(`${at}.fileSystem`);
      read.set(glance, read.get(glance) ?? key);
    }
    for (const access of ["read", "write", "deny"]) if (places[access].size) lines.push({ label: ACCESS[access], value: [...places[access].values()].join("\n") });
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
  /** The request does not wait any more: nothing can be approved. */
  ended?: boolean;
  /** Why nothing can be approved although the request waits: the item is not in progress. */
  state?: Closed;
}

/** An item that is not in progress: it is over, or its state is missing or not a known word. */
export type Closed = "over" | "unreadable";

/** What an item will do, as far as a card shows it: its command, or its changes without their text. */
export type Evidence = { command: string } | { changes: Json[] };

/** A request as a card shows it: what an approval is given for. */
export interface Seen {
  method: string;
  params: unknown;
  /** What its item says, where the request does not say it itself; null when that is not known. */
  item: Evidence | null;
  /** Only when its item is not in progress. */
  state?: Closed;
  /** The mark its host gave this arrival of the request. Only an editor's host gives one; the other followers know none. */
  arrival?: string | number;
}

/** Whether two values of a message are the same one, whatever the order of their fields. */
export function same(one: unknown, other: unknown): boolean {
  if (Array.isArray(one)) return Array.isArray(other) && one.length === other.length && one.every((entry, index) => same(entry, other[index]));
  if (!isObject(one)) return Object.is(one, other);
  const keys = Object.keys(one);
  return isObject(other) && Object.keys(other).length === keys.length && keys.every((key) => Object.hasOwn(other, key) && same(one[key], other[key]));
}

const FILE_CHANGE = "item/fileChange/requestApproval";
const PATCHED = "item/fileChange/patchUpdated";
/** Items kept with what they say, for the requests that may name them: the newest, and those in progress before the others. */
const MAX_ITEMS = 256;
/** Items kept by their id alone, once they are not among those: that one is over must not be forgotten. */
const MAX_ENDED = 65536;
const idOf = (value: unknown): string => (typeof value === "string" ? value : "");

/**
 * What an item says: evidence, null when it cannot be read, undefined for a kind no request asks
 * about. The only place that decides whether an item can be read.
 */
function evidenceOf(item: Json): Evidence | null | undefined {
  if (item.type === "commandExecution") return typeof item.command === "string" ? { command: item.command } : null;
  if (item.type !== "fileChange") return typeof item.type === "string" ? undefined : null;
  if (!changeLines(item.changes).length) return null;
  return {
    changes: (item.changes as { path: string; kind: Json }[]).map(({ path, kind }) => ({ path, kind: { type: kind.type, ...(absent(kind.move_path) ? {} : { move_path: kind.move_path }) } })),
  };
}

/** The kinds of item a request asks about, and every other one. */
type Kind = "command" | "changes" | "other";
const kindOf = (item: Json): Kind => (item.type === "commandExecution" ? "command" : item.type === "fileChange" ? "changes" : "other");

/** What is known of an item: what it says, null when that could not be read, and its state; none was told by a list of changes alone. */
interface Known {
  evidence: Evidence | null;
  state?: "running" | Closed;
  kind: Kind;
  /** What it said when it could last be read: one that is over begins again only as this. Null: as nothing. */
  last: Evidence | null;
}
const isClosed = (state: Known["state"]): state is Closed => state === "over" || state === "unreadable";

/** Whether a request of this method cannot be about an item of this kind. One for permissions can be about any. */
const misses = (method: string, kind: Kind): boolean => (method === FILE_CHANGE ? kind !== "changes" : method === "item/commandExecution/requestApproval" && kind !== "command");

/** The state of an item as the server gives it: `status` is a required field of each kind that can ask. */
function stateOf(item: Json): "running" | Closed {
  if (item.status === "inProgress") return "running";
  return item.status === "completed" || item.status === "failed" || item.status === "declined" ? "over" : "unreadable";
}

/** An item of which only this much is known. */
const only = (state?: Closed): Known => ({ evidence: null, state, kind: "other", last: null });

interface Waiting {
  method: string;
  params: unknown;
  thread: string;
  turn: string;
  item: string;
  /** What the server routes its answer by, within the turn. */
  call: string;
  /** What the item said when this was asked; null once that is withdrawn, undefined if it said nothing. */
  evidence: Evidence | null | undefined;
  /** Its item is not in progress, or was not once while this waited. */
  closed?: Closed;
  /** The mark its host gave this arrival of it, if it gives any (`arrival` beside the id). */
  arrival?: string | number;
}

/** A request that another one took the place of. */
export interface Ended {
  id: unknown;
  thread: string;
}

/**
 * Follows one connection to an agent's server: every message, in the order it came. The same rule as
 * `Asked` of ragon-rs/web/src/approvals.rs and of the phone page; all three are held to
 * ragon-rs/web/vectors.
 */
export class Asked {
  /** What is known of each item, by thread, turn and item. */
  private readonly items = new Map<string, Known>();
  /**
   * The items that `items` has no place for, each with how it is closed; none for one of another kind
   * than a request asks about. A copy shares it until one of the two writes to it.
   */
  private ended = new Map<string, Closed | undefined>();
  private shared = false;
  /** Not even all ids could be kept: an item that is not known may be one that is over. */
  private lost = false;
  /** The approvals waiting, by request id, whatever their thread. */
  private readonly waiting = new Map<string, Waiting>();
  /** Counts the changes to what waits. */
  version = 0;

  clone(): Asked {
    const copy = new Asked();
    for (const [key, known] of this.items) copy.items.set(key, known);
    copy.ended = this.ended;
    copy.lost = this.lost;
    copy.shared = this.shared = true;
    for (const [key, entry] of this.waiting) copy.waiting.set(key, { ...entry });
    copy.version = this.version;
    return copy;
  }

  clear(): void {
    this.items.clear();
    this.ended = new Map();
    this.shared = this.lost = false;
    this.waiting.clear();
    this.version += 1;
  }

  private known(key: string): Known | undefined {
    return this.items.get(key) ?? (this.ended.has(key) ? only(this.ended.get(key)) : this.lost ? only("unreadable") : undefined);
  }

  /** Takes in one message of the server. Returns the approvals that a newer request took the place of. */
  take(message: unknown): Ended[] {
    if (!isObject(message)) return [];
    const params = isObject(message.params) ? message.params : {};
    if (typeof message.method === "string") {
      if ("id" in message) return this.ask(message.id, message.method, params, message.arrival);
      this.notice(message.method, params);
    } else if (isObject(message.result) && isObject(message.result.thread)) this.snapshot(message.result.thread);
    return [];
  }

  private ask(id: unknown, method: string, params: Json, mark: unknown): Ended[] {
    const key = JSON.stringify(id);
    const ended: Ended[] = [];
    const before = this.waiting.get(key);
    const arrival = typeof mark === "string" || typeof mark === "number" ? mark : undefined;
    const again = before !== undefined && before.method === method && same(before.params, params) && before.arrival === arrival;
    if (before && !again) {
      this.end(key);
      ended.push({ id, thread: before.thread });
    }
    if (!Object.hasOwn(KNOWN, method)) return ended;
    const [thread, turn, item] = [idOf(params.threadId) || idOf(params.conversationId), idOf(params.turnId), idOf(params.itemId) || idOf(params.callId)];
    const call = idOf(params.approvalId) || item;
    // The server keeps one waiting question for each call of a turn: an answer to an older one would reach this one.
    if (method !== "item/permissions/requestApproval") {
      for (const [other, entry] of [...this.waiting]) {
        if (other === key || entry.method === "item/permissions/requestApproval" || !call || entry.thread !== thread || entry.turn !== turn || entry.call !== call) continue;
        this.end(other);
        ended.push({ id: JSON.parse(other) as unknown, thread });
      }
    }
    const known = thread && turn && item ? this.known(JSON.stringify([thread, turn, item])) : undefined;
    const now = known?.evidence;
    // Sent again as it was (a thread opened again): what was withdrawn stays so.
    const evidence = again && before.evidence !== undefined ? (same(before.evidence, now) ? before.evidence : null) : now;
    // The server says that a change began before it asks about it: one it only listed is not known to be in progress.
    const state = known?.state ?? (known && method === FILE_CHANGE ? "unreadable" : undefined);
    const closed = (again ? before.closed : undefined) ?? (isClosed(state) ? state : known && misses(method, known.kind) ? "unreadable" : undefined);
    if (!again || !same(before.evidence, evidence) || before.closed !== closed) this.version += 1;
    this.waiting.set(key, { method, params, thread, turn, item, call, evidence, ...(closed ? { closed } : {}), ...(arrival === undefined ? {} : { arrival }) });
    return ended;
  }

  private notice(method: string, params: Json): void {
    const thread = idOf(params.threadId);
    const cut = !absent(params.truncated);
    switch (method) {
      case "serverRequest/resolved":
        this.end(JSON.stringify(params.requestId));
        break;
      case "item/started":
      case "item/completed":
      case PATCHED: {
        const item = method === PATCHED ? { type: "fileChange", id: params.itemId, changes: params.changes } : params.item;
        // Whatever the item's own state says: a list of changes has none, and the end is the end.
        const said = method === PATCHED ? "none" : method === "item/completed" ? "over" : undefined;
        if (cut) this.unread(thread, idOf(params.turnId), idOf(params.itemId) || idOf(isObject(item) ? item.id : null));
        else this.tell(thread, idOf(params.turnId), item, said);
        break;
      }
      case "turn/started":
      case "turn/completed": {
        const turn = isObject(params.turn) ? params.turn : {};
        const id = idOf(turn.id) || idOf(params.turnId);
        if (cut || !(absent(turn.items) || Array.isArray(turn.items))) this.unread(thread, id, "");
        else for (const item of (turn.items ?? []) as unknown[]) this.tell(thread, id, item);
        // The server withdraws what a turn asked when it ends and when another begins.
        for (const [key, entry] of [...this.waiting]) {
          if (thread && entry.thread !== thread) continue;
          if (method === "turn/completed" ? !id || entry.turn === id : id && entry.turn && entry.turn !== id) this.end(key);
        }
        break;
      }
    }
  }

  /** A thread as the server describes it (`thread/resume`, `thread/read`): from before what is known, or after. One told otherwise is not known. */
  private snapshot(described: Json): void {
    const thread = idOf(described.id);
    for (const turn of Array.isArray(described.turns) ? (described.turns as unknown[]) : []) {
      const id = isObject(turn) ? idOf(turn.id) : "";
      for (const item of isObject(turn) && Array.isArray(turn.items) ? (turn.items as unknown[]) : []) this.tell(thread, id, item, undefined, true);
    }
  }

  /** `said`: the state its message gives the item, where the item's own does not count. */
  private tell(thread: string, turn: string, item: unknown, said?: "over" | "none", snapshot = false): void {
    const id = isObject(item) ? idOf(item.id) : "";
    // One that does not say whose it is may be about any.
    if (!thread || !turn || !id) return this.unread(thread, turn, id);
    const key = JSON.stringify([thread, turn, id]);
    const known = this.known(key);
    const typed = typeof (item as Json).type === "string";
    // One that does not say its kind is taken for the one it was.
    const kind = typed ? kindOf(item as Json) : (known?.kind ?? "other");
    const about = (entry: Waiting) => entry.thread === thread && entry.turn === turn && entry.item === id;
    if (typed && kind === "other" && (!known || known.kind === "other")) {
      if (!known) this.forget(key);
      return this.withdraw(about, null, isClosed(known?.state) ? known.state : undefined, kind);
    }
    let evidence = evidenceOf(item as Json) ?? null;
    let state = said === "none" ? known?.state : (said ?? stateOf(item as Json));
    let last = evidence ?? known?.last ?? null;
    // Whether this can be the one that was known: what it says now is what it said last, or cannot be read.
    const itself = known !== undefined && known.last !== null && (evidence === null || same(known.last, evidence));
    if (known && known.kind !== kind) {
      // Another kind of item under the id is another operation.
      state = known.state === "over" || state === "over" ? "over" : "unreadable";
      last = null;
    } else if (known && snapshot) {
      if (!same(known.evidence, evidence)) evidence = null;
      // From before what is known, or after: an end stays one, and nothing else makes up for a state that is not known.
      if (known.state !== undefined && known.state !== state) state = known.state === "over" || state === "over" ? "over" : "unreadable";
      last = itself ? known.last : null;
    } else if (isClosed(known?.state)) {
      // It begins again only as what it was: the server asks again about a command that the sandbox refused.
      if (state === "running" && !(itself && evidence)) state = known.state;
      last = itself ? known.last : null;
    }
    this.keep(key, { evidence, state, kind, last });
    this.withdraw(about, evidence, isClosed(state) ? state : undefined, kind);
  }

  private keep(key: string, known: Known): void {
    this.items.delete(key);
    this.items.set(key, known);
    if (this.items.size <= MAX_ITEMS) return;
    const [oldest] = this.items.keys();
    const gone = [...this.items].find(([, { state }]) => state !== "running")?.[0] ?? oldest;
    const { state } = this.items.get(gone)!;
    this.items.delete(gone);
    this.forget(gone, isClosed(state) ? state : "unreadable");
  }

  /** Keeps no more of an item than its id and how it is closed. */
  private forget(key: string, state?: Closed): void {
    if (!this.ended.has(key) && this.ended.size >= MAX_ENDED) {
      this.lost = true;
      return;
    }
    if (this.shared) this.ended = new Map(this.ended);
    this.shared = false;
    this.ended.set(key, state);
  }

  /** Nothing is known any more of the items this names; an empty name is any. */
  private unread(thread: string, turn: string, item: string): void {
    const about = (of: string, on: string, id: string) => (!thread || of === thread) && (!turn || !on || on === turn) && (!item || !id || id === item);
    for (const key of this.items.keys()) {
      const [of, on, id] = JSON.parse(key) as [string, string, string];
      if (about(of, on, id)) this.items.set(key, { ...this.items.get(key)!, evidence: null, state: "unreadable" });
    }
    const key = JSON.stringify([thread, turn, item]);
    if (thread && turn && item) this.keep(key, { ...(this.known(key) ?? only()), evidence: null, state: "unreadable" });
    this.withdraw((entry) => about(entry.thread, entry.turn, entry.item), null, "unreadable");
  }

  /** News of the item these requests are about: what they showed goes when it says otherwise, and one that is closed stays so. */
  private withdraw(from: (entry: Waiting) => boolean, evidence: Evidence | null, closed: Closed | undefined, kind?: Kind): void {
    for (const entry of this.waiting.values()) {
      if (!from(entry)) continue;
      const why = closed ?? (kind && misses(entry.method, kind) ? "unreadable" : undefined);
      const [otherwise, closes] = [entry.evidence && !same(entry.evidence, evidence), why && !entry.closed];
      if (otherwise) entry.evidence = null;
      if (closes) entry.closed = why;
      if (otherwise || closes) this.version += 1;
    }
  }

  private end(key: string): void {
    if (this.waiting.delete(key)) this.version += 1;
  }

  /** What a card shows of a waiting approval; null when it does not wait. */
  seen(id: unknown): Seen | null {
    const entry = this.waiting.get(JSON.stringify(id));
    if (!entry) return null;
    const { method, params, evidence, closed, arrival } = entry;
    const wants = method === FILE_CHANGE ? "changes" : method === "item/commandExecution/requestApproval" && !idOf((params as Json).command) ? "command" : null;
    return { method, params, item: wants && evidence && wants in evidence ? evidence : null, ...(closed ? { state: closed } : {}), ...(arrival === undefined ? {} : { arrival }) };
  }

  /** Whether an approval of what a card showed may still be given. */
  passes(id: unknown, seen: unknown): boolean {
    const now = this.seen(id);
    return now !== null && !now.state && same(seen, now) && (now.method !== FILE_CHANGE || now.item !== null);
  }

  /**
   * Why an answer is not passed on, or null: asked by the last component on this side, with nothing
   * between this and the sending. An approval says what its card showed (`seen`); a refusal of the
   * request that waits always may.
   */
  refusal(message: unknown): string | null {
    if (!isObject(message) || "method" in message || !("id" in message)) return null;
    const answer = isObject(message.result) ? message.result : {};
    // The server takes a message with both for an answer.
    if (!absent(message.error) && message.result === undefined) return null;
    const method = this.waiting.get(JSON.stringify(message.id))?.method;
    if (method !== undefined) {
      if (!fits(method, answer)) return MISFIT;
      if (refuses(method, answer)) return null;
    }
    // Another kind of question may wait under the id by now: only an answer that approves nothing goes to it.
    if (method === undefined && absent(message.seen) && absent(answer.decision) && absent(answer.permissions)) return null;
    return this.passes(message.id, message.seen) ? null : CHANGED;
  }
}

/** The refusal of an approval of what is not asked any more; `CHANGED` of ragon-rs/web/src/approvals.rs says the same. */
export const CHANGED = "this request has changed since it was shown";

/** The refusal of an answer with a field its request does not take; `MISFIT` of ragon-rs/web/src/approvals.rs says the same. */
export const MISFIT = "this answer does not fit the request that waits";

/** The item of a request as a card takes it. */
export function askedItem(seen: Seen | null): AskedItem {
  if (!seen) return { files: [], ended: true };
  const state = seen.state ? { state: seen.state } : {};
  if (seen.item && "command" in seen.item) return { command: seen.item.command, files: [], ...state };
  return { files: seen.item ? seen.item.changes.map((change) => changeLine(change.path, change.kind)) : [], ...state };
}

/** Why a request whose item is not in progress can only be declined, in words. */
export const CLOSED: Record<Closed, string> = {
  over: "The agent says that this step is already over, so it can only be declined.",
  unreadable: "The agent did not say that this step is in progress, so it can only be declined.",
};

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
  // A list that is none, or holds one answer that is not read, says nothing of what is offered.
  const offered = p.availableDecisions, ofCommand = method === "item/commandExecution/requestApproval";
  if (KNOWN[method].includes("availableDecisions") && !absent(offered) && !(Array.isArray(offered) && offered.every((answer) => answerRead(answer, ofCommand)))) unshown.push("availableDecisions");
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
        if (!known) unshown.push("networkApprovalContext.protocol");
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
    const files = isObject(p.fileChanges) ? readable(Object.entries(p.fileChanges).map(([path, change]) => changeLine(path, change, true))) : [];
    if (files.length) lines.push({ label: "Files", value: files.join("\n") });
    else unshown.push("fileChanges");
  }
  // "local" is the machine the card's own session runs on.
  if (p.environmentId !== "local" && KNOWN[method].includes("environmentId")) line("Environment", text("environmentId"));
  return { command: plainText(command), reason, lines, unshown };
}

const KINDS: Record<string, string> = { add: "Create", delete: "Delete", update: "Change" };

/** The fields of an operation of the older request, and the one that holds its text. */
const OLDER: Record<string, readonly string[]> = { add: ["content"], delete: ["content"], update: ["unified_diff", "move_path"] };

/** One changed file in words; empty when its path or any part of its operation is not understood. */
function changeLine(path: unknown, kind: unknown, older = false): string {
  if (typeof path !== "string" || !path.trim() || !isObject(kind) || typeof kind.type !== "string" || !Object.hasOwn(KINDS, kind.type)) return "";
  // Only an update can also move the file; the older request has the text of each operation in it.
  const fields = older ? OLDER[kind.type] : kind.type === "update" ? ["move_path"] : [];
  if (!onlyKeys(kind, ["type", ...fields]) || (older && typeof kind[fields[0]] !== "string")) return "";
  const to = kind.move_path;
  if (absent(to)) return `${KINDS[kind.type]} ${plainLine(path)}`;
  return typeof to === "string" && to.trim() ? `Move ${plainLine(path)} to ${plainLine(to)}` : "";
}

/** A list with one line that could not be read says nothing: the rest would pass for the whole. */
const readable = (lines: string[]): string[] => (lines.includes("") ? [] : lines);

/** One line for each change of a `fileChange` item, with where a moved file goes; none when one of them cannot be read. */
export function changeLines(changes: unknown): string[] {
  if (!Array.isArray(changes)) return [];
  return readable(changes.map((change) => (isObject(change) && typeof change.diff === "string" && onlyKeys(change, ["path", "kind", "diff"]) ? changeLine(change.path, change.kind) : "")));
}

/**
 * Whether a request's own list of answers has this one, and every answer of it is read whole. A request
 * without a list is an older server's, which takes each.
 */
export function permits(params: unknown, decision: string): boolean {
  const listed = isObject(params) ? params.availableDecisions : null;
  return absent(listed) || (Array.isArray(listed) && listed.every((answer) => answerRead(answer, true)) && listed.includes(decision));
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
  scope?: unknown;
}

/**
 * Whether an answer holds only what a request of this method takes. The server reads an answer by the
 * method and drops the rest, so a word of refusal beside a grant would still grant. Both rules are
 * held to ragon-rs/web/vectors/approval-answers.json.
 */
function fits(method: string, answer: object): boolean {
  const fields = method === "item/permissions/requestApproval" ? ["permissions", "scope"] : ["decision"];
  return Object.entries(answer).every(([field, value]) => value === undefined || fields.includes(field));
}

/** Whether an answer refuses a request of this method, and does nothing else. */
export function refuses(method: string, answer: ApprovalAnswer): boolean {
  if (!isApproval(method) || !fits(method, answer)) return false;
  const { decision, permissions, scope } = answer;
  switch (method) {
    case "item/permissions/requestApproval":
      return isObject(permissions) && Object.keys(permissions).length === 0 && (scope === undefined || scope === "turn");
    case "execCommandApproval":
    case "applyPatchApproval":
      return decision === "abort" || (isObject(decision) && Object.keys(decision).join() === "denied" && isObject(decision.denied)
        && Object.keys(decision.denied).join() === "rejection" && typeof decision.denied.rejection === "string");
    default:
      return decision === "decline" || decision === "cancel";
  }
}

/** Whether a request takes this approving answer. */
function takes(method: string, params: unknown, { decision, permissions }: ApprovalAnswer): boolean {
  switch (method) {
    case "item/commandExecution/requestApproval":
      return commandChoices(params, false).some((choice) => same(choice.decision, decision));
    case "item/fileChange/requestApproval":
      return (decision === "accept" || decision === "acceptForSession") && permits(params, decision);
    case "execCommandApproval":
    case "applyPatchApproval":
      return decision === "approved" || decision === "approved_for_session";
    case "item/permissions/requestApproval": {
      const wanted = isObject(params) && isObject(params.permissions) ? params.permissions : {};
      return decision === undefined && isObject(permissions) && Object.entries(permissions).every(([key, value]) => same(value, wanted[key]));
    }
    default:
      return false;
  }
}

/** Whether a request is an approval, the kind `mayAnswer` decides about. */
export const isApproval = (method: string): boolean => Object.hasOwn(KNOWN, method);

/**
 * The one decision about an answer to an approval, asked by its button, by the Enter key and by what
 * sends it. A refusal of this request is always possible. An answer that approves needs a request that is shown whole
 * that takes this answer, and whose item is in progress, and `complete`: that the other side is known to have sent all of it.
 */
export function mayAnswer(method: string, params: unknown, item: AskedItem, answer: ApprovalAnswer, complete = true): boolean {
  if (refuses(method, answer)) return true;
  return complete && !item.ended && !item.state && fits(method, answer) && approvalScope(method, params, item).unshown.length === 0 && takes(method, params, answer);
}
