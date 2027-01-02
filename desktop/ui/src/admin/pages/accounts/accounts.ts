import { adminLocale, formatDateTime } from "../../../i18n";
import { accountsText } from "./english";
import type { AdminTransport, Inputs, Request } from "../../transport";

export const inviteRoles = ["user", "admin"] as const;
export type InviteRole = typeof inviteRoles[number];
export const inviteDurations = ["1h", "24h", "7d", "30d"] as const;

const KEY_SELECTOR = /^[0-9a-f]{32}:[0-9a-f]{32}$/;
const SECRET_OR_HASH = /sk-ragon-[A-Za-z0-9_-]{43}|[0-9a-fA-F]{64}/g;
const GROUP_NAME = /^[a-z0-9][a-z0-9-]{0,62}$/;
const PICK_SAFE = /^[^\u0000-\u001f\u007f-\u009f/\\]{1,256}$/;

export interface LimitPair {
  sessions: number | null;
  tokensPerDay: number | null;
}

export interface SessionEntry {
  id: string;
  client: string;
  device: string;
  lastUse: number | null;
}

export interface ChannelEntry {
  id: string;
  kind: string;
}

export interface AccountEntry {
  username: string;
  role: "user" | "admin";
  created: number;
  lastUse: number | null;
  group: string | null;
  limits: LimitPair;
  effectiveLimits: LimitPair;
  devices: string[];
  sessions: SessionEntry[];
  channels: ChannelEntry[];
  /** Seconds the sign-in lock lasts; null when the node did not report it. */
  lockedFor: number | null;
  userId: string | null;
  hasPassword: boolean | null;
}

export interface RemovedEntry {
  selector: string;
  name: string;
  removed: number;
  keptUntil: number;
  hasChat: boolean;
}

export interface RegularKeyEntry {
  selector: string;
  username: string;
  name: string;
  lastUse: number | null;
}

export interface OpenInviteEntry {
  id: string;
  role: "user" | "admin";
  group: string | null;
  note: string | null;
  issuedBy: string;
  expires: number;
}

export interface GroupEntry {
  name: string;
  members: string[];
  sessions: number | null;
  tokensPerDay: number | null;
}

/** What an older release kept by name only. Nobody has it until an admin gives it to the account. */
export interface SetAsideEntry extends LimitPair {
  name: string;
  userId: string | null;
  group: string | null;
}

export interface AccountsSnapshot {
  users: AccountEntry[];
  removed: RemovedEntry[];
  keys: RegularKeyEntry[];
  keysUnavailable: boolean;
  fleetLimits: LimitPair;
  invites: OpenInviteEntry[];
  groups: GroupEntry[];
  setAside: SetAsideEntry[];
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const validPick = (value: unknown): value is string =>
  typeof value === "string" && value !== "." && value !== ".." && PICK_SAFE.test(value);

const redactLabel = (text: string): string => text.replace(SECRET_OR_HASH, "[redacted]");

const pad2 = (n: number): string => String(n).padStart(2, "0");

/** Formats epoch seconds as `YYYY-MM-DD HH:MM UTC` (or `Never` when null/unset). */
export function formatEpochUtc(epochSeconds: number | null | undefined, empty = "Never"): string {
  if (typeof epochSeconds !== "number" || !Number.isFinite(epochSeconds) || epochSeconds <= 0) {
    return empty;
  }
  const date = new Date(epochSeconds * 1000);
  if (adminLocale() !== "en") return accountsText.utcTime(formatDateTime(date));
  const ymd = `${date.getUTCFullYear()}-${pad2(date.getUTCMonth() + 1)}-${pad2(date.getUTCDate())}`;
  const hm = `${pad2(date.getUTCHours())}:${pad2(date.getUTCMinutes())}`;
  return `${ymd} ${hm} UTC`;
}

function parseLimitPair(raw: unknown): LimitPair {
  if (!isRecord(raw)) return { sessions: null, tokensPerDay: null };
  const sessions = typeof raw.sessions === "number" && Number.isInteger(raw.sessions) ? raw.sessions : null;
  const tokensPerDay = typeof raw.tokensPerDay === "number" && Number.isInteger(raw.tokensPerDay) ? raw.tokensPerDay : null;
  return { sessions, tokensPerDay };
}

/** Parses and strictly minimizes `node.user.list`, `node.user.invites`, and `node.group.list` fields. */
export function parseAccountsSnapshot(
  userFields: unknown,
  inviteFields: unknown,
  groupFields: unknown,
): AccountsSnapshot | undefined {
  if (!isRecord(userFields) || !Array.isArray(userFields.users)) return undefined;
  const users: AccountEntry[] = [];
  for (const raw of userFields.users) {
    if (!isRecord(raw) || !validPick(raw.username)) return undefined;
    if (raw.service === true) continue;
    const role = raw.role === "admin" ? "admin" : raw.role === "user" ? "user" : null;
    if (!role || typeof raw.created !== "number") return undefined;
    const devices = Array.isArray(raw.devices) ? raw.devices.filter(validPick) : [];
    const sessions: SessionEntry[] = [];
    if (Array.isArray(raw.sessions)) {
      for (const s of raw.sessions) {
        if (isRecord(s) && validPick(s.id) && typeof s.client === "string" && typeof s.device === "string") {
          sessions.push({
            id: s.id,
            client: redactLabel(s.client),
            device: redactLabel(s.device),
            lastUse: typeof s.lastUse === "number" ? s.lastUse : null,
          });
        }
      }
    }
    const channels: ChannelEntry[] = [];
    if (Array.isArray(raw.channels)) {
      for (const ch of raw.channels) {
        if (isRecord(ch) && validPick(ch.id) && typeof ch.kind === "string") {
          channels.push({ id: ch.id, kind: redactLabel(ch.kind) });
        }
      }
    }
    users.push({
      username: raw.username,
      role,
      created: raw.created,
      lastUse: typeof raw.lastUse === "number" ? raw.lastUse : null,
      group: typeof raw.group === "string" ? raw.group : null,
      limits: parseLimitPair(raw.limits),
      effectiveLimits: parseLimitPair(raw.effectiveLimits),
      devices,
      sessions,
      channels,
      userId: typeof raw.userId === "string" && raw.userId ? raw.userId : null,
      hasPassword: typeof raw.hasPassword === "boolean" ? raw.hasPassword : null,
      lockedFor: typeof raw.lockedFor === "number" && Number.isFinite(raw.lockedFor) ? Math.max(0, Math.floor(raw.lockedFor)) : null,
    });
  }

  const removed: RemovedEntry[] = [];
  if (Array.isArray(userFields.removed)) {
    for (const raw of userFields.removed) {
      if (!isRecord(raw) || typeof raw.name !== "string" || typeof raw.keptUntil !== "number") return undefined;
      const selector = validPick(raw.selector) ? raw.selector : validPick(raw.name) ? raw.name : null;
      if (!selector) continue;
      removed.push({
        selector,
        name: redactLabel(raw.name),
        removed: typeof raw.removed === "number" ? raw.removed : 0,
        keptUntil: raw.keptUntil,
        hasChat: raw.hasChat === true,
      });
    }
  }

  const keysUnavailable = userFields.keysUnavailable === true || userFields.keys === null;
  const keys: RegularKeyEntry[] = [];
  if (!keysUnavailable) {
    if (!Array.isArray(userFields.keys)) return undefined;
    for (const raw of userFields.keys) {
      if (
        !isRecord(raw)
        || typeof raw.selector !== "string"
        || !KEY_SELECTOR.test(raw.selector)
        || !validPick(raw.username)
        || typeof raw.name !== "string"
      ) {
        return undefined;
      }
      keys.push({
        selector: raw.selector,
        username: raw.username,
        name: redactLabel(raw.name),
        lastUse: typeof raw.lastUse === "number" ? raw.lastUse : null,
      });
    }
  }

  const invites: OpenInviteEntry[] = [];
  if (isRecord(inviteFields) && Array.isArray(inviteFields.invites)) {
    for (const raw of inviteFields.invites) {
      if (!isRecord(raw) || !validPick(raw.id) || (raw.role !== "user" && raw.role !== "admin")) return undefined;
      invites.push({
        id: raw.id,
        role: raw.role,
        group: typeof raw.group === "string" ? raw.group : null,
        note: typeof raw.note === "string" ? redactLabel(raw.note) : null,
        issuedBy: typeof raw.issuedBy === "string" ? raw.issuedBy : "",
        expires: typeof raw.expires === "number" ? raw.expires : 0,
      });
    }
  }

  const groups: GroupEntry[] = [];
  if (isRecord(groupFields) && Array.isArray(groupFields.groups)) {
    for (const raw of groupFields.groups) {
      if (!isRecord(raw) || typeof raw.name !== "string" || !Array.isArray(raw.members)) return undefined;
      const limits = parseLimitPair(raw);
      groups.push({
        name: raw.name,
        members: raw.members.filter(validPick),
        sessions: limits.sessions,
        tokensPerDay: limits.tokensPerDay,
      });
    }
  }
  const setAside: SetAsideEntry[] = [];
  if (isRecord(groupFields) && Array.isArray(groupFields.setAside)) {
    for (const raw of groupFields.setAside) {
      if (!isRecord(raw) || !validPick(raw.name)) return undefined;
      setAside.push({
        name: raw.name,
        userId: typeof raw.userId === "string" && raw.userId ? raw.userId : null,
        group: typeof raw.group === "string" ? raw.group : null,
        ...parseLimitPair(raw),
      });
    }
  }
  const fleetLimits = isRecord(groupFields) && isRecord(groupFields.fleet)
    ? parseLimitPair(groupFields.fleet)
    : parseLimitPair(userFields.fleetLimits);

  return { users, removed, keys, keysUnavailable, fleetLimits, invites, groups, setAside };
}

const ACCOUNTS_PICK_LISTS = [
  "node.user.list",
  "node.user.invites",
  "node.group.list",
  "node.user.removed",
  "node.user.devices",
  "node.user.sessions",
  "node.user.channels",
] as const;

/** Reads the authoritative primary's Accounts snapshot through `node` and refreshes host pick lists. */
export async function loadAccounts(transport: AdminTransport, node: string): Promise<AccountsSnapshot | undefined> {
  const [userFields, inviteFields, groupFields] = await Promise.all([
    transport.read(node, "node.user.list", { sessions: true }),
    transport.read(node, "node.user.invites", {}),
    transport.read(node, "node.group.list", {}),
  ]);
  const snapshot = parseAccountsSnapshot(userFields, inviteFields, groupFields);
  if (!snapshot) return undefined;
  if (transport.fetchPicks) {
    await Promise.all(ACCOUNTS_PICK_LISTS.map(list => transport.fetchPicks!(node, list).catch(() => [])));
    if (!snapshot.keysUnavailable) {
      await transport.fetchPicks(node, "node.user.keys").catch(() => {
        snapshot.keysUnavailable = true;
        snapshot.keys = [];
      });
    }
  }
  return snapshot;
}

export function inviteRequest(
  node: string,
  role: string,
  expires: string,
  groups: readonly string[],
  group?: string,
  note?: string,
): Request {
  if (!(inviteRoles as readonly string[]).includes(role)) throw new Error("role");
  if (!/^[1-9][0-9]{0,5}[smhd]$/.test(expires)) throw new Error("expires");
  const inputs: Inputs = { role, expires };
  if (group) {
    if (!groups.includes(group)) throw new Error("group");
    inputs.group = group;
  }
  if (note && note.trim()) {
    const trimmed = note.trim();
    if (trimmed.startsWith("-") || trimmed.length > 200) throw new Error("note");
    inputs.note = trimmed;
  }
  return { node, action: "node.user.invite", inputs };
}

export function inviteRevokeRequest(node: string, invite: string, openIds: readonly string[]): Request {
  if (!openIds.includes(invite)) throw new Error("invite");
  return { node, action: "node.user.invite-revoke", inputs: { invite } };
}

export function resetRequest(
  node: string,
  account: AccountEntry,
  channel?: string,
  handOver?: boolean,
): Request {
  if (channel) {
    if (handOver || !account.channels.some(entry => entry.id === channel)) throw new Error("channel");
    return { node, action: "node.user.reset", inputs: { name: account.username, channel } };
  }
  if (!handOver || account.channels.length > 0) throw new Error("handOver");
  return { node, action: "node.user.reset", inputs: { name: account.username, handOver: true } };
}

export function stopKeyRequest(node: string, entry: RegularKeyEntry, keys: readonly RegularKeyEntry[]): Request {
  const known = keys.find(item => item.selector === entry.selector && item.username === entry.username);
  if (!known || !KEY_SELECTOR.test(known.selector)) throw new Error("key");
  return { node, action: "node.user.stop", inputs: { name: known.username, key: known.selector } };
}

export function stopTargetRequest(
  node: string,
  account: AccountEntry,
  kind: "device" | "session",
  target: string,
): Request {
  if (kind === "device") {
    if (!account.devices.includes(target)) throw new Error("device");
    return { node, action: "node.user.stop", inputs: { name: account.username, device: target } };
  }
  if (!account.sessions.some(item => item.id === target)) throw new Error("session");
  return { node, action: "node.user.stop", inputs: { name: account.username, session: target } };
}

function parseOptionalInt(raw: string, max: number): number | undefined {
  const trimmed = raw.trim();
  if (!trimmed) return undefined;
  const n = Number(trimmed);
  if (!Number.isInteger(n) || n < 0 || n > max) throw new Error("limit");
  return n;
}

/** A field of a save whose result the last read list may not show: the save is running, or its answer was lost. */
export interface OpenField { action: string; target: unknown; field: string; save: Inputs; lost: boolean }

export function fieldsOfSave({ action, inputs }: Request): OpenField[] {
  const { name, group, expectedMembers: _, userId: _user, memberIds: _members, setAside: _aside, ...fields } = inputs;
  return Object.keys(fields).map(field => ({ action, target: name ?? group, field, save: inputs, lost: false }));
}

/** The open fields of one person's limits or of one group. */
export function openFieldsOf(open: readonly OpenField[], action: string, target: string): string[] {
  return open.filter(entry => entry.action === action && entry.target === target).map(entry => entry.field);
}

/** What the person form changed: the limits typed in for this person and not saved yet. */
export interface LimitEdits { username: string; sessions?: string; tokensPerDay?: string }

/** The limits the person form shows: the saved ones, with the edits on top. */
export function limitsDraft(saved: LimitPair, edits: LimitEdits) {
  return {
    sessions: edits.sessions ?? String(saved.sessions ?? ""),
    tokensPerDay: edits.tokensPerDay ?? String(saved.tokensPerDay ?? ""),
  };
}

/** A person's limits after the node accepted a save: the sent ones, and the others as last read. */
export function savedLimits(before: LimitPair, sent: Inputs): LimitPair {
  return { ...before, ...Object.fromEntries(["sessions", "tokensPerDay"].filter(key => key in sent).map(key => [key, sent[key]])) };
}

/** A limit put back to its saved value follows the next read. */
export function unsavedLimit(raw: string | undefined, saved: number | null): string | undefined {
  return raw !== undefined && (raw.trim() ? Number(raw) : null) === saved ? undefined : raw;
}

/** The edits a save leaves: those typed for somebody else, changed again while it ran, or of a field still open. */
export function unsavedLimitEdits(edits: LimitEdits, username: string, saved: LimitPair, open: readonly string[] = []): LimitEdits {
  if (edits.username !== username) return edits;
  const left = (limit: keyof LimitPair) => (open.includes(limit) ? edits[limit] : unsavedLimit(edits[limit], saved[limit]));
  return { username, sessions: left("sessions"), tokensPerDay: left("tokensPerDay") };
}

/**
 * The edits after typing in one limit. One put back to its saved value is no edit any more, so the next read shows
 * what the node has; while a save of that limit is open the saved value is not known, and what is typed stays.
 */
export function typeLimit(edits: LimitEdits, limit: keyof LimitPair, raw: string, saved: LimitPair, open: readonly string[]): LimitEdits {
  const typed = { ...edits, [limit]: raw };
  return { ...typed, [limit]: unsavedLimitEdits(typed, edits.username, saved, open)[limit] };
}

/**
 * Sends only the limits that were changed: one left out stays as it is, null clears it. `resend` names the edited
 * limits whose saved value is not known; they are sent also when they equal the last read one.
 */
export function userLimitsRequest(
  node: string,
  username: string,
  users: readonly string[],
  saved: LimitPair,
  sessionsRaw: string,
  tokensRaw: string,
  resend: readonly string[] = [],
  userId: string | null = null,
): Request {
  if (!users.includes(username)) throw new Error("user");
  const inputs: Inputs = userId ? { name: username, userId } : { name: username };
  const sessions = parseOptionalInt(sessionsRaw, 64) ?? null;
  const tokens = parseOptionalInt(tokensRaw, 100_000_000) ?? null;
  if (sessions !== saved.sessions || resend.includes("sessions")) inputs.sessions = sessions;
  if (tokens !== saved.tokensPerDay || resend.includes("tokensPerDay")) inputs.tokensPerDay = tokens;
  return { node, action: "node.user.limits", inputs };
}

/** Gives the account what is set aside under its name, or drops that. */
export function setAsideRequest(node: string, { name, userId }: SetAsideEntry, choice: "give" | "drop"): Request {
  if (!userId) throw new Error("user");
  return { node, action: "node.user.limits", inputs: { name, userId, setAside: choice } };
}

/** The names that belong to another account in `next` than in `before`: an edit made for one is not for the other. */
export function replacedNames(before: AccountsSnapshot | undefined, next: AccountsSnapshot): string[] {
  const ids = new Map(before?.users.map(u => [u.username, u.userId]));
  return next.users.filter(u => ids.has(u.username) && ids.get(u.username) !== u.userId).map(u => u.username);
}

/** The group edits without the ticks of `names`. */
export function withoutTicks(edits: GroupEdits, names: readonly string[]): GroupEdits {
  return { ...edits, ticks: Object.fromEntries(Object.entries(edits.ticks).filter(([name]) => !names.includes(name))) };
}

/** What the group form changed: ticked and unticked names, and the limits typed in; anything else was left alone. */
export interface GroupEdits { ticks: Readonly<Record<string, boolean>>; sessions?: string; tokens?: string }

/** Keep only changes that the group save left unsaved, and those of a field still open. */
export function unsavedGroupEdits(edits: GroupEdits, saved: GroupEntry | undefined, open: readonly string[] = []): GroupEdits {
  return {
    ticks: open.includes("members") ? edits.ticks : Object.fromEntries(Object.entries(edits.ticks)
      .filter(([name, checked]) => checked !== (saved?.members.includes(name) ?? false))),
    sessions: open.includes("sessions") ? edits.sessions : unsavedLimit(edits.sessions, saved?.sessions ?? null),
    tokens: open.includes("tokensPerDay") ? edits.tokens : unsavedLimit(edits.tokens, saved?.tokensPerDay ?? null),
  };
}

/** The members and limits the group form shows: the saved group's, with the edits on top. */
export function groupDraft(saved: GroupEntry | undefined, edits: GroupEdits, users: readonly string[]) {
  return {
    // Own entries only: "constructor" is a valid account name, and every object inherits one.
    members: users.filter(name => (Object.prototype.hasOwnProperty.call(edits.ticks, name)
      ? edits.ticks[name]
      : saved?.members.includes(name) ?? false)),
    sessions: edits.sessions ?? String(saved?.sessions ?? ""),
    tokens: edits.tokens ?? String(saved?.tokensPerDay ?? ""),
  };
}

/**
 * Sends only what was changed: a field left out stays as it is, an empty list or null clears it. An edit of an
 * `open` field is sent also when it equals the last read value. The members go with the IDs in `people`, so that a
 * name that went to someone else meanwhile is refused.
 */
export function groupSetRequest(
  node: string,
  group: string,
  saved: GroupEntry | undefined,
  edits: GroupEdits,
  people: readonly Pick<AccountEntry, "username" | "userId">[],
  open: readonly string[] = [],
): Request {
  const users = people.map(u => u.username);
  if (!GROUP_NAME.test(group)) throw new Error("group");
  const inputs: Inputs = { group };
  const draft = groupDraft(saved, edits, users);
  const membersOpen = open.includes("members") && Object.keys(edits.ticks).length > 0;
  if (membersOpen || users.some(name => draft.members.includes(name) !== (saved?.members.includes(name) ?? false))) {
    inputs.members = draft.members;
    const ids = people.filter(u => draft.members.includes(u.username)).flatMap(u => u.userId ?? []);
    if (ids.length && ids.length === draft.members.length) inputs.memberIds = ids;
    inputs.expectedMembers = JSON.stringify([...(saved?.members ?? [])].sort());
  }
  const sessions = parseOptionalInt(draft.sessions, 64);
  const tokens = parseOptionalInt(draft.tokens, 100_000_000);
  if (edits.sessions !== undefined && (sessions !== undefined || open.includes("sessions") || (saved?.sessions ?? null) !== null)) inputs.sessions = sessions ?? null;
  if (edits.tokens !== undefined && (tokens !== undefined || open.includes("tokensPerDay") || (saved?.tokensPerDay ?? null) !== null)) inputs.tokensPerDay = tokens ?? null;
  return { node, action: "node.group.set", inputs };
}

export function groupRemoveRequest(node: string, group: string, groups: readonly string[]): Request {
  if (!groups.includes(group)) throw new Error("group");
  return { node, action: "node.group.remove", inputs: { group } };
}

export function roleRequest(
  node: string,
  action: "node.user.promote" | "node.user.demote",
  username: string,
  users: readonly string[],
): Request {
  if (!users.includes(username)) throw new Error("user");
  return { node, action, inputs: { name: username } };
}

export function removeUserRequest(node: string, username: string, users: readonly string[]): Request {
  if (!users.includes(username)) throw new Error("user");
  return { node, action: "node.user.remove", inputs: { name: username } };
}

export function removedUserRequest(
  node: string,
  action: "node.user.restore" | "node.user.purge",
  selector: string,
  removed: readonly RemovedEntry[],
): Request {
  if (!removed.some(item => item.selector === selector)) throw new Error("removed");
  return { node, action, inputs: { name: selector } };
}

/** One authenticated page of feedback from the primary accounts service. */
export async function readFeedbackPage(
  token: string, offset: number, signal: AbortSignal,
): Promise<{ entries: Array<{ id: string; username: string; text: string }>; next: number | null }> {
  const reply = await fetch(`/ragon/v1/feedback?offset=${offset}`, {
    headers: { Authorization: `Bearer ${token}` }, cache: "no-store", redirect: "error", signal,
  });
  if (!reply.ok) throw new Error(accountsText.feedbackUnavailable);
  if (!reply.body) throw new Error(accountsText.feedbackMissing);
  const reader = reply.body.getReader();
  const decoder = new TextDecoder("utf-8", { fatal: true });
  const chunks: string[] = [];
  let size = 0;
  try {
    for (;;) {
      const chunk = await reader.read();
      if (chunk.done) break;
      size += chunk.value.byteLength;
      if (size > 4 * 1024 * 1024) throw new Error(accountsText.feedbackTooLarge);
      chunks.push(decoder.decode(chunk.value, { stream: true }));
    }
    chunks.push(decoder.decode());
  } catch (error) {
    await reader.cancel();
    throw error;
  } finally {
    reader.releaseLock();
  }
  const page = JSON.parse(chunks.join(""));
  if (!page || !Array.isArray(page.entries) || page.entries.length > 8 ||
      !page.entries.every((e: Record<string, unknown> | null) =>
        e && typeof e.id === "string" && typeof e.username === "string" && typeof e.text === "string") ||
      !(page.next === null || (Number.isSafeInteger(page.next) && page.next > offset))) {
    throw new Error(accountsText.feedbackInvalid);
  }
  return page;
}
