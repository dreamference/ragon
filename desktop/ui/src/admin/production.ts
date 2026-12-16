import { en } from "./english";
import { helpEn } from "./help/helpText";
import { accountsText } from "./pages/accounts/english";
import { parseNames, parseStatus } from "./pages/backups/backups";
import { backupsText } from "./pages/backups/english";
import { forgeText } from "./pages/forge/english";
import {
  allowsDeveloperAction,
  capabilityFromNode,
  developerActions,
  isDeveloperActionId,
  parseSourceCapability,
  type SourceCapability,
} from "./pages/developer/developer";
import {
  hostActions,
  parseBundleJobStatus,
  type BundleJobStatus,
  type DownloadedBundle,
} from "./pages/host/host";
import {
  isSidecarsActionId,
  registerSidecarsHelp,
  sidecarsActions,
} from "./pages/sidecars/sidecars";
import {
  isKeysActionId,
  keysActions,
  registerKeysHelp,
} from "./pages/keys/keys";
import { jobsText } from "./pages/jobs/english";
import {
  humanActionLabel,
  NO_CANCEL_ACTIONS,
  parseJobRecord,
} from "./pages/jobs/jobs";
import type { Action, AdminTransport, IdleLockState, Inputs, Job, JobState, NodeInfo, Request, Result, StepUpRequired } from "./transport";
import { sendOnV1, withBools } from "./v1Send";

registerSidecarsHelp(helpEn);
registerKeysHelp(helpEn);

type ObjectValue = Record<string, unknown>;
type AdminMessage = { type: string } & ObjectValue;
type Answer = { status: number; body: unknown };
type Send = (message: AdminMessage) => Promise<Answer>;

function object(value: unknown): ObjectValue {
  if (value === null || typeof value !== "object" || Array.isArray(value)) throw new Error(en.failed);
  return value as ObjectValue;
}

// A same-origin POST carries the browser's own Origin. The Electron main process uses GET
// for the equivalent read messages and keeps the primary's TLS pin and token outside the page.
export async function webAdminMessage({ type, ...fields }: AdminMessage): Promise<Answer> {
  const match = /^admin\/(catalogue|nodes|pick|run|stepUp|unlock|cancel|job|jobs|logTicket)$/.exec(type);
  if (!match) throw new Error(en.failed);
  const token = localStorage.getItem("ragon.account.token");
  const headers: Record<string, string> = { "Content-Type": "application/json", Accept: "application/json" };
  if (token) headers.Authorization = `Bearer ${token}`;
  const answer = async (url: string, init: RequestInit): Promise<Answer> => {
    const reply = await fetch(url, { ...init, credentials: "same-origin", cache: "no-store", redirect: "error" });
    const body: unknown = reply.headers.get("content-type")?.includes("application/json") ? await reply.json() : null;
    return { status: reply.status, body };
  };
  const onV1 = sendOnV1(type, fields, request => answer(request.url, {
    method: request.method,
    headers: { Accept: "application/json", ...(token && { Authorization: `Bearer ${token}` }), ...request.headers },
    body: request.body,
  }));
  return onV1 ?? answer(`/api/admin/${match[1]}`, { method: "POST", headers, body: JSON.stringify(fields) });
}

const JOB_ID_RE = /^[0-9a-f]{16}$/;
const SAFE_BUNDLE_NAME_RE = /^[A-Za-z0-9._-]{1,128}\.tar\.gz$/;

function parseDispositionName(disposition: string | null, fallback: string): string {
  if (!disposition) return fallback;
  const match = /filename="?([A-Za-z0-9._-]+\.tar\.gz)"?/i.exec(disposition);
  return match && SAFE_BUNDLE_NAME_RE.test(match[1]) ? match[1] : fallback;
}

function decodeBase64Bytes(encoded: string): Uint8Array {
  const binary = atob(encoded);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return bytes;
}

async function webDownloadBundle(node: string, jobId: string): Promise<DownloadedBundle> {
  if (!JOB_ID_RE.test(jobId)) throw new Error(en.failed);
  const token = localStorage.getItem("ragon.account.token");
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
    Accept: "application/gzip, application/octet-stream",
  };
  if (token) headers.Authorization = `Bearer ${token}`;
  const reply = await fetch(`/api/admin/jobs/${encodeURIComponent(jobId)}/download`, {
    method: "POST",
    headers,
    body: JSON.stringify({ node }),
    credentials: "same-origin",
    cache: "no-store",
    redirect: "error",
  });
  if (reply.status !== 200) throw new Error(en.failed);
  const contentType = reply.headers.get("content-type") ?? "";
  if (!contentType.includes("application/gzip") && !contentType.includes("application/octet-stream")) {
    throw new Error(en.failed);
  }
  const bytes = new Uint8Array(await reply.arrayBuffer());
  if (bytes.byteLength < 2 || bytes[0] !== 0x1f || bytes[1] !== 0x8b) throw new Error(en.failed);
  const fallback = `ragon-support-${node.replace(/[^A-Za-z0-9._-]/g, "_")}-${jobId}.tar.gz`;
  const fileName = parseDispositionName(reply.headers.get("content-disposition"), fallback);
  return { fileName, bytes };
}

function successful({ status, body }: Answer): ObjectValue {
  if (status < 200 || status >= 300) throw new Error(en.failed);
  return object(body);
}

function errorMessage(body: unknown, fallback: string): string {
  if (body !== null && typeof body === "object" && !Array.isArray(body)) {
    const raw = (body as ObjectValue).error;
    if (typeof raw === "string" && raw.trim()) return raw.trim();
  }
  return fallback;
}

function nonce(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

async function encodeInputs(inputs: Inputs): Promise<ObjectValue> {
  return Object.fromEntries(await Promise.all(Object.keys(inputs).sort().map(async key => {
    const value = inputs[key];
    if (Array.isArray(value) || typeof value !== "object") return [key, value];
    const bytes = new Uint8Array(await value.arrayBuffer());
    let binary = "";
    for (const byte of bytes) binary += String.fromCharCode(byte);
    return [key, { data: btoa(binary), name: value.name, size: value.size, type: value.type }];
  })));
}

function nodesFrom(answer: ObjectValue): NodeInfo[] {
  if (!Array.isArray(answer.nodes)) throw new Error(en.failed);
  return answer.nodes.map(raw => {
    const node = object(raw);
    if (typeof node.id !== "string" || typeof node.name !== "string") throw new Error(en.failed);
    const state = node.state === "offline" || node.state === "online" ? node.state : "unknown";
    const cap = parseSourceCapability(node);
    return {
      id: node.id,
      name: node.name,
      state,
      ...(cap ? { hasSource: cap.hasSource, sources: { codex: cap.codex, desktop: cap.desktop } } : {}),
    };
  });
}

// The shared shell renders forms only for actions with their own presentation. The
// catalogue remains authoritative for which action ids are available on this primary.
const summary: Action = {
  id: "dashboard.summary", area: "dashboard", label: en.summary, risk: "read", inputs: {},
  effect: node => en.page(en.summary, node), command: () => "ragon-admin status",
};

const groupActions: Action[] = [
  ["allow", "Allow a group"], ["disallow", "Disallow a group"], ["list", "List allowed groups"],
  ["member-add", "Add a named member"], ["member-remove", "Remove a named member"],
  ["member-list", "List named members"],
].map(([verb, label]) => {
  const inputs: Action["inputs"] = {
    messenger: { label: "Messenger", kind: ["telegram", "discord", "matrix", "signal"] },
  };
  if (verb !== "list") inputs.group = { label: "Group ID (include the messenger prefix)", kind: "text:160" };
  if (verb === "member-add" || verb === "member-remove") inputs.user = { label: "Stable member ID", kind: "text:160" };
  return {
    id: `chat.group.${verb}`, area: "messengers", label, inputs,
    risk: verb.endsWith("list") ? "read" : "risky",
    effect: node => en.page(label, node), command: () => "",
  };
});

const backupActions: Action[] = [
  { id: "backup.status", area: "backups", label: en.backupStatus, risk: "read", inputs: {},
    effect: node => en.page(en.backupStatus, node), command: () => "" },
  { id: "backup.destinations", area: "backups", label: en.backupDestinations, risk: "read",
    inputs: { node: { label: en.node, kind: "pick:node.list" } },
    effect: node => en.page(en.backupDestinations, node), command: () => "" },
  { id: "backup.destination", area: "backups", label: backupsText.setDestination, risk: "danger",
    inputs: { destination: { label: backupsText.destination, kind: "pick:backup.destinations" },
      passphrase: { label: backupsText.passphrase, kind: "secret" } },
    effect: (node, inputs) => backupsText.destinationEffect(String(inputs.destination), node), command: () => "" },
  { id: "backup.set", area: "backups", label: backupsText.setSchedule, risk: "change",
    inputs: { every: { label: backupsText.schedule, kind: ["day", "week"] },
      at: { label: backupsText.at, kind: "time" } },
    effect: en.backupScheduleEffect, command: () => "" },
  { id: "backup.now", area: "backups", label: backupsText.backUpNow, risk: "change",
    inputs: { nodes: { label: en.node, kind: "list:pick:node.list?" } },
    effect: en.backupNowEffect, command: () => "" },
  { id: "backup.restore", area: "backups", label: backupsText.restoreButton, risk: "danger",
    inputs: { backup: { label: backupsText.restore, kind: "pick:backup.list" },
      passphrase: { label: backupsText.restorePassphrase, kind: "secret?" } },
    effect: (node, inputs) => backupsText.restoreEffect(String(inputs.backup), node), command: () => "" },
];

const accountsActions: Action[] = [
  { id: "node.user.list", area: "accounts", label: accountsText.title, risk: "read",
    inputs: { sessions: { label: accountsText.stopSession, kind: "bool" } },
    effect: node => en.page(accountsText.title, node), command: () => "" },
  { id: "node.user.invites", area: "accounts", label: accountsText.openInvites, risk: "read", inputs: {},
    effect: node => en.page(accountsText.openInvites, node), command: () => "" },
  { id: "node.user.channels", area: "accounts", label: accountsText.resetChannel, risk: "read",
    inputs: { name: { label: en.name, kind: "pick:node.user.list" } },
    effect: node => en.page(accountsText.resetChannel, node), command: () => "" },
  { id: "node.group.list", area: "accounts", label: accountsText.groupsHeading, risk: "read", inputs: {},
    effect: node => en.page(accountsText.groupsHeading, node), command: () => "" },
  { id: "node.user.invite", area: "accounts", label: accountsText.createInvite, risk: "change",
    when: inputs => inputs.role === "admin" ? "danger" : undefined,
    inputs: { role: { label: accountsText.inviteRole, kind: ["user", "admin"] },
      expires: { label: accountsText.inviteExpires, kind: "duration" },
      group: { label: accountsText.inviteGroup, kind: "pick:node.group.list?" },
      note: { label: accountsText.inviteNote, kind: "text?" } },
    effect: (node, inputs) => accountsText.inviteEffect(String(inputs.role ?? "user"), node), command: () => "" },
  { id: "node.user.invite-revoke", area: "accounts", label: accountsText.revokeInvite, risk: "change",
    inputs: { invite: { label: accountsText.openInvites, kind: "pick:node.user.invites" } },
    effect: node => en.page(accountsText.revokeInvite, node), command: () => "" },
  { id: "node.user.reset", area: "accounts", label: accountsText.sendReset, risk: "danger",
    inputs: { name: { label: accountsText.resetAccount, kind: "pick:node.user.list" },
      channel: { label: accountsText.resetChannel, kind: "pick:node.user.channels?" },
      handOver: { label: accountsText.resetHandOverLabel, kind: "bool?" } },
    effect: (node, inputs) => accountsText.resetEffect(String(inputs.name ?? ""), node), command: () => "" },
  { id: "node.user.remove", area: "accounts", label: accountsText.deleteUser, risk: "danger",
    inputs: { name: { label: en.name, kind: "pick:node.user.list" } },
    effect: (node, inputs) => accountsText.deleteEffect(String(inputs.name ?? ""), node), command: () => "" },
  { id: "node.user.restore", area: "accounts", label: accountsText.restoreUser, risk: "risky",
    inputs: { name: { label: en.name, kind: "pick:node.user.removed" } },
    effect: (node, inputs) => accountsText.restoreEffect(String(inputs.name ?? ""), node), command: () => "" },
  { id: "node.user.purge", area: "accounts", label: accountsText.purgeUser, risk: "danger",
    inputs: { name: { label: en.name, kind: "pick:node.user.removed" } },
    effect: (node, inputs) => accountsText.purgeEffect(String(inputs.name ?? ""), node), command: () => "" },
  { id: "node.user.stop", area: "accounts", label: accountsText.stopButton, risk: "risky",
    inputs: { name: { label: en.name, kind: "pick:node.user.list" },
      device: { label: accountsText.stopDevice, kind: "pick:node.user.devices?" },
      key: { label: accountsText.revokeKey, kind: "pick:node.user.keys?" },
      session: { label: accountsText.stopSession, kind: "pick:node.user.sessions?" } },
    effect: (node, inputs) => accountsText.stopTargetEffect("session", String(inputs.name ?? ""), node), command: () => "" },
  { id: "node.user.limits", area: "accounts", label: accountsText.saveLimits, risk: "change",
    inputs: { name: { label: accountsText.limitsAccount, kind: "pick:node.user.list" },
      sessions: { label: accountsText.maxSessions, kind: "int:0..64?" },
      tokensPerDay: { label: accountsText.maxTokens, kind: "int:0..100000000?" } },
    effect: (node, inputs) => accountsText.limitsEffect(String(inputs.name ?? ""), node), command: () => "" },
  { id: "node.group.set", area: "accounts", label: accountsText.saveGroup, risk: "change",
    inputs: { group: { label: accountsText.groupName, kind: "name" },
      members: { label: accountsText.groupMembers, kind: "list:pick:node.user.list?" },
      sessions: { label: accountsText.groupSessions, kind: "int:0..64?" },
      tokensPerDay: { label: accountsText.groupTokens, kind: "int:0..100000000?" } },
    effect: (node, inputs) => accountsText.groupSetEffect(String(inputs.group ?? ""), node), command: () => "" },
  { id: "node.group.remove", area: "accounts", label: accountsText.removeGroup, risk: "risky",
    inputs: { group: { label: accountsText.groupName, kind: "pick:node.group.list" } },
    effect: (node, inputs) => accountsText.groupRemoveEffect(String(inputs.group ?? ""), node), command: () => "" },
  { id: "node.user.promote", area: "accounts", label: accountsText.promote, risk: "danger",
    inputs: { name: { label: en.name, kind: "pick:node.user.list" } },
    effect: (node, inputs) => accountsText.promoteEffect(String(inputs.name ?? ""), node), command: () => "" },
  { id: "node.user.demote", area: "accounts", label: accountsText.demote, risk: "danger",
    inputs: { name: { label: en.name, kind: "pick:node.user.list" } },
    effect: (node, inputs) => accountsText.demoteEffect(String(inputs.name ?? ""), node, false), command: () => "" },
];

const forgeActions: Action[] = [
  { id: "forge.status", area: "forge", label: en.forgeStatus, risk: "read", inputs: {},
    effect: node => en.page(en.forgeStatus, node), command: () => "ragon-admin forge status" },
  { id: "forge.storage", area: "forge", label: en.forgeStorage, risk: "read", inputs: {},
    effect: node => en.page(en.forgeStorage, node), command: () => "" },
  { id: "forge.on", area: "forge", label: forgeText.turnOn, risk: "change", inputs: {},
    effect: forgeText.turnOnEffect, command: () => "ragon-admin forge on" },
  { id: "forge.off", area: "forge", label: forgeText.turnOff, risk: "risky", inputs: {},
    effect: forgeText.turnOffEffect, command: () => "ragon-admin forge off" },
];

function allowsOnce(request: Request): boolean {
  if (
    isDeveloperActionId(request.action) ||
    isSidecarsActionId(request.action) ||
    isKeysActionId(request.action) ||
    request.action === "diag.bundle" ||
    request.action.startsWith("host.") ||
    request.action.startsWith("backup.") ||
    request.action.startsWith("node.group.") ||
    (request.action.startsWith("forge.") && request.action !== "forge.password")
  ) {
    return false;
  }
  if (!request.action.startsWith("node.user.")) return true;
  if (request.action === "node.user.invite") return true;
  if (request.action === "node.user.key") return Boolean(request.inputs.keyName);
  if (request.action === "node.user.reset") return request.inputs.handOver === true && !request.inputs.channel;
  return false;
}

/** Every action the shell presents on a page (the Ask reference's page side reads this list). */
export const presentedActions = (): Action[] =>
  [summary, ...groupActions, ...backupActions, ...accountsActions, ...forgeActions, ...developerActions, ...hostActions, ...sidecarsActions, ...keysActions];
function coalesceLockKey(message: AdminMessage): string | null {
  switch (message.type) {
    case "admin/job":
    case "admin/jobs":
    case "admin/nodes":
    case "admin/catalogue":
    case "admin/pick":
      return JSON.stringify(message);
    default:
      return null;
  }
}

export async function connectAdmin(send: Send, accounts: boolean): Promise<AdminTransport> {
  let inventory: ObjectValue = { primary: "primary", nodes: [] };
  let nodes: NodeInfo[] = [{ id: "primary", name: "Primary", state: "unknown" }];
  let primary = "primary";
  let actions: ObjectValue = {};
  let available: Action[] = [];
  let bootstrapPending = false;

  const picks = new Map<string, string[]>();
  const jobs = new Map<string, Job>();
  const jobListeners = new Set<() => void>();
  const notifyJobs = () => {
    for (const listener of jobListeners) listener();
  };
  const resolveActionLabel = (actionId: string): string =>
    humanActionLabel(actionId, available.find(item => item.id === actionId)?.label);
  const ingestJobs = (rawList: unknown, scopedNode?: string) => {
    if (!Array.isArray(rawList)) return;
    const seen = new Set<string>();
    for (const item of rawList) {
      const parsed = parseJobRecord(item, resolveActionLabel, (item && typeof item === "object" && typeof (item as ObjectValue).id === "string") ? jobs.get(String((item as ObjectValue).id)) : undefined);
      if (!parsed) continue;
      seen.add(parsed.id);
      jobs.set(parsed.id, parsed);
    }
    for (const [id, existing] of jobs) {
      if (scopedNode && existing.node !== scopedNode) continue;
      if (!seen.has(id) && existing.state !== "cancelling") {
        jobs.delete(id);
      }
    }
    notifyJobs();
  };

  let idleLock: IdleLockState = { locked: false, busy: false, error: "" };
  const idleListeners = new Set<() => void>();
  interface LockedWaiter {
    key: string | null;
    message: AdminMessage;
    promise?: Promise<Answer>;
    resolve(answer: Answer): void;
    reject(error: Error): void;
  }
  const lockedWaiters: LockedWaiter[] = [];
  const setIdle = (next: IdleLockState) => {
    idleLock = next;
    for (const listener of idleListeners) listener();
  };

  const nodeSources = new Map<string, SourceCapability | null>();
  const sourceListeners = new Set<() => void>();
  const sourceInFlight = new Map<string, Promise<SourceCapability | null>>();

  const loadBootstrap = async (): Promise<"ok" | "locked"> => {
    const [nodesReply, catalogueReply] = await Promise.all([
      send({ type: "admin/nodes" }),
      send({ type: "admin/catalogue" }),
    ]);
    if (nodesReply.status === 423 || catalogueReply.status === 423) {
      return "locked";
    }
    const nextInventory = successful(nodesReply);
    const nextCatalogue = successful(catalogueReply);
    const nextNodes = nodesFrom(nextInventory);
    if (nextNodes.length === 0) throw new Error(en.failed);
    inventory = nextInventory;
    nodes = nextNodes;
    primary = nextNodes.some(node => node.id === nextInventory.primary)
      ? String(nextInventory.primary)
      : nextNodes[0].id;
    actions = object(nextCatalogue.actions);
    available = presentedActions().filter(
      action => Object.hasOwn(actions, action.id) && object(actions[action.id]).risk === action.risk,
    );
    for (const node of nextNodes) {
      const seeded = capabilityFromNode(node);
      if (seeded) nodeSources.set(node.id, seeded);
    }
    const hasJobsMessage =
      nextCatalogue.messages !== null &&
      typeof nextCatalogue.messages === "object" &&
      !Array.isArray(nextCatalogue.messages) &&
      Object.hasOwn(nextCatalogue.messages, "admin/jobs");
    if (hasJobsMessage) {
      await send({ type: "admin/jobs", state: "all" })
        .then(reply => {
          if (reply.status === 423) {
            setIdle({ locked: true, busy: false, error: "" });
            return;
          }
          if (
            reply.status >= 200 &&
            reply.status < 300 &&
            reply.body !== null &&
            typeof reply.body === "object" &&
            !Array.isArray(reply.body)
          ) {
            ingestJobs((reply.body as ObjectValue).jobs);
          }
        })
        .catch(() => {});
    }
    return "ok";
  };

  const initialBoot = await loadBootstrap();
  if (initialBoot === "locked") {
    bootstrapPending = true;
    idleLock = { locked: true, busy: false, error: "", bootstrap: true };
  }

  const parkLocked = (message: AdminMessage): Promise<Answer> => {
    const key = coalesceLockKey(message);
    if (key !== null) {
      const existing = lockedWaiters.find(item => item.key === key);
      if (existing?.promise) return existing.promise;
    }
    let resolveFn!: (answer: Answer) => void;
    let rejectFn!: (error: Error) => void;
    const waiter: LockedWaiter = {
      key,
      message,
      resolve: answer => resolveFn(answer),
      reject: error => rejectFn(error),
    };
    const promise = new Promise<Answer>((resolve, reject) => {
      resolveFn = resolve;
      rejectFn = reject;
    });
    waiter.promise = promise;
    lockedWaiters.push(waiter);
    return promise;
  };

  const call = async (message: AdminMessage): Promise<Answer> => {
    if (idleLock.locked && message.type !== "admin/unlock") {
      return parkLocked(message);
    }
    const reply = await send(message);
    if (reply.status !== 423 || message.type === "admin/unlock") return reply;
    setIdle({ locked: true, busy: false, error: "", ...(bootstrapPending ? { bootstrap: true } : {}) });
    return parkLocked(message);
  };
  const recordSource = (node: string, next: SourceCapability | null) => {
    const prev = nodeSources.get(node);
    if (
      prev?.hasSource === next?.hasSource &&
      prev?.codex === next?.codex &&
      prev?.desktop === next?.desktop &&
      nodeSources.has(node)
    ) {
      return;
    }
    nodeSources.set(node, next);
    for (const listener of sourceListeners) listener();
  };
  const known = (node: string) => {
    if (!nodes.some(item => item.id === node)) throw new Error(en.failed);
  };
  // Accounts and groups live on the primary, and v1 (the web page's route) takes them only there.
  const home = (name: string, node: string) =>
    send === webAdminMessage && /^node\.(user|group)\./.test(name) ? primary : node;
  const submit = async ({ action, node, inputs }: Request, stepUp?: string) => {
    known(node);
    if (action.startsWith("chat.group.") && node !== inventory.primary) throw new Error(en.failed);
    if (!Object.hasOwn(actions, action)) throw new Error(en.failed);
    return call({ type: "admin/run", action, node: home(action, node), inputs: await encodeInputs(withBools(action, inputs)), nonce: nonce(), ...(stepUp && { stepUp }) });
  };
  const read = async (node: string, action: string, inputs: Record<string, string | number | boolean>) => {
    if (!Object.hasOwn(actions, action) || object(actions[action]).risk !== "read") throw new Error(en.failed);
    try {
      const body = successful(await submit({ node, action, inputs }));
      if (body.ok !== true) throw new Error(en.failed);
      const fields = object(body.result).fields;
      if (action === "dashboard.summary") {
        recordSource(node, parseSourceCapability(fields));
      }
      return fields;
    } catch (error) {
      if (action === "dashboard.summary" && !nodeSources.has(node)) {
        recordSource(node, null);
      }
      throw error;
    }
  };
  const cancelJob = async (id: string): Promise<void> => {
    const current = jobs.get(id);
    if (!current) throw new Error(en.failed);
    const priorState: JobState = current.state === "cancelling" ? "running" : current.state;
    jobs.set(id, { ...current, state: "cancelling", cancelError: undefined });
    notifyJobs();
    let reply: Answer;
    try {
      reply = await call({ type: "admin/cancel", job: id, nonce: nonce() });
    } catch (err) {
      const reason = err instanceof Error && err.message ? err.message : jobsText.cancelFailed;
      const latest = jobs.get(id) ?? current;
      jobs.set(id, { ...latest, state: priorState, cancelError: reason });
      notifyJobs();
      throw new Error(reason);
    }
    const isOk =
      reply.status >= 200 &&
      reply.status < 300 &&
      reply.body !== null &&
      typeof reply.body === "object" &&
      !Array.isArray(reply.body) &&
      (reply.body as ObjectValue).ok === true;
    if (!isOk) {
      const reason = errorMessage(reply.body, jobsText.cancelFailed);
      const latest = jobs.get(id) ?? current;
      jobs.set(id, { ...latest, state: priorState, cancelError: reason });
      notifyJobs();
      throw new Error(reason);
    }
    const latest = jobs.get(id) ?? current;
    const nextStateRaw = (reply.body as ObjectValue).state;
    const nextState: JobState =
      nextStateRaw === "queued" || nextStateRaw === "running" || nextStateRaw === "cancelling"
        ? "cancelling"
        : nextStateRaw === "done" ||
            nextStateRaw === "failed" ||
            nextStateRaw === "interrupted" ||
            nextStateRaw === "cancelled"
          ? nextStateRaw
          : "cancelled";
    jobs.set(id, { ...latest, state: nextState, cancelError: undefined });
    notifyJobs();
  };

  return {
    get nodes() {
      return nodes;
    },
    get primary() {
      return primary;
    },
    sourceCapability: node => nodeSources.get(node) ?? null,
    watchSourceCapability(listener) {
      sourceListeners.add(listener);
      return () => { sourceListeners.delete(listener); };
    },
    async probeSourceCapability(node) {
      known(node);
      if (nodeSources.has(node)) return nodeSources.get(node) ?? null;
      if (!Object.hasOwn(actions, "dashboard.summary")) return null;
      const existing = sourceInFlight.get(node);
      if (existing) return existing;
      const pending = read(node, "dashboard.summary", {})
        .then(fields => parseSourceCapability(fields))
        .catch(() => null)
        .finally(() => { sourceInFlight.delete(node); });
      sourceInFlight.set(node, pending);
      return pending;
    },
    catalogue: node => available.filter(action => (!action.id.startsWith("chat.group.") || node === inventory.primary) && allowsDeveloperAction(action.id, nodeSources.get(node) ?? null)),
    picks: (node, list) => picks.get(JSON.stringify([node, list])) ?? [],
    async fetchPicks(node, list) {
      known(node);
      // These picks come from the selected node's backup reads. backup.list is a
      // picker identifier, and the node returns its inventory in backup.status.
      const values = list === "backup.destinations"
        ? parseNames({ summary: "", fields: object(await read(node, list, { node })) })
        : list === "backup.list"
          ? parseStatus({ summary: "", fields: object(await read(node, "backup.status", {})) })?.backups?.map(backup => backup.file) ?? []
          : successful(await call({ type: "admin/pick", node: home(list, node), list })).items;
      if (!Array.isArray(values) || !values.every(value => typeof value === "string")) throw new Error(en.failed);
      picks.set(JSON.stringify([node, list]), values);
      return values;
    },
    async stepUp({ node, action, inputs }, proof) {
      known(node);
      if (!accounts) return proof;
      const encoded = new TextEncoder().encode(JSON.stringify(await encodeInputs(withBools(action, inputs))));
      const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", encoded));
      const inputsHash = Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("");
      const { token } = successful(await call({ type: "admin/stepUp", node: home(action, node), action, inputsHash, password: proof }));
      if (typeof token !== "string") throw new Error(en.failed);
      return token;
    },
    async run(request, token): Promise<Result | StepUpRequired> {
      const reply = await submit(request, token);
      if (reply.status === 428) {
        const { stepUp, risk } = object(reply.body);
        if (stepUp === "required" && (risk === "risky" || risk === "danger")) return { stepUp, risk };
      }
      if (isSidecarsActionId(request.action) && reply.status === 503 && request.action === "desktop.install") {
        return {
          ok: false,
          refused: "root_unavailable",
          summary: "Desktop sandbox profile setup requires the root-helper ticket path or running `ragon-admin desktop install` at the node.",
        };
      }
      if (isSidecarsActionId(request.action) && reply.status === 502 && reply.body != null) {
        const errObj = object(reply.body);
        if (typeof errObj.error === "string" && errObj.error.trim()) {
          return { ok: false, summary: errObj.error };
        }
      }
      const body = successful(reply);
      if (body.ok === false && body.result != null) {
        const result = object(body.result);
        if (result.greyed === true && typeof result.reason === "string" && result.reason.trim()) {
          return { summary: result.reason, greyed: true };
        }
        if (
          isSidecarsActionId(request.action) &&
          typeof result.refused === "string" &&
          typeof result.summary === "string" &&
          result.summary.trim()
        ) {
          return { ok: false, refused: result.refused, summary: result.summary };
        }
      }
      if (body.ok !== true) throw new Error(en.failed);
      if (typeof body.job === "string") {
        const label = resolveActionLabel(request.action);
        const existing = jobs.get(body.job);
        jobs.set(body.job, {
          id: body.job,
          node: request.node,
          action: request.action,
          label,
          state: existing?.state ?? "running",
          cancellable: !NO_CANCEL_ACTIONS.has(request.action),
          inputs: request.inputs,
          ...(existing?.started ? { started: existing.started } : {}),
          log: existing?.log ?? [],
        });
        notifyJobs();
        return { job: body.job, summary: en.started };
      }
      const result = object(body.result);
      const once = !allowsOnce(request) || result.once == null ? undefined : Object.fromEntries(Object.entries(object(result.once)).filter(
        (entry): entry is [string, string] => typeof entry[1] === "string",
      ));
      return {
        summary: typeof result.summary === "string" ? result.summary : "",
        ...(object(actions[request.action]).risk === "read" && result.fields != null ? { fields: object(result.fields) } : {}),
        ...(once && Object.keys(once).length ? { once } : {}),
      };
    },
    read,
    jobs: node => [...jobs.values()].filter(job => job.node === node),
    watchJobs(listener) {
      jobListeners.add(listener);
      return () => { jobListeners.delete(listener); };
    },
    async refreshJobs(targetNode) {
      if (targetNode !== undefined) known(targetNode);
      const body = successful(await call({
        type: "admin/jobs",
        ...(targetNode !== undefined ? { node: targetNode } : {}),
        state: "all",
      }));
      ingestJobs(body.jobs, targetNode);
      return targetNode !== undefined
        ? [...jobs.values()].filter(job => job.node === targetNode)
        : [...jobs.values()];
    },
    async readJob(id) {
      if (!JOB_ID_RE.test(id)) return jobs.get(id) ?? null;
      const body = successful(await call({ type: "admin/job", job: id }));
      const parsed = parseJobRecord(body.job, resolveActionLabel, jobs.get(id));
      if (!parsed) return jobs.get(id) ?? null;
      jobs.set(id, parsed);
      notifyJobs();
      return parsed;
    },
    cancelJob,
    cancel(id) {
      if (!jobs.has(id)) return;
      void cancelJob(id).catch(() => {});
    },
    idleLock: () => idleLock,
    watchIdleLock(listener) {
      idleListeners.add(listener);
      return () => { idleListeners.delete(listener); };
    },
    async unlock(password) {
      if (!password) {
        setIdle({ locked: true, busy: false, error: en.idleUnlockFailed, ...(bootstrapPending ? { bootstrap: true } : {}) });
        return false;
      }
      setIdle({ locked: true, busy: true, error: "", ...(bootstrapPending ? { bootstrap: true } : {}) });
      let reply: Answer;
      try {
        reply = await send({ type: "admin/unlock", password });
      } catch {
        setIdle({ locked: true, busy: false, error: en.failed, ...(bootstrapPending ? { bootstrap: true } : {}) });
        return false;
      }
      const ok =
        reply.status >= 200 &&
        reply.status < 300 &&
        reply.body !== null &&
        typeof reply.body === "object" &&
        !Array.isArray(reply.body) &&
        (reply.body as ObjectValue).ok === true;
      if (!ok) {
        setIdle({
          locked: true,
          busy: false,
          error: errorMessage(reply.body, en.idleUnlockFailed),
          ...(bootstrapPending ? { bootstrap: true } : {}),
        });
        return false;
      }
      if (bootstrapPending) {
        let loaded: "ok" | "locked";
        try {
          loaded = await loadBootstrap();
        } catch {
          setIdle({ locked: true, busy: false, error: en.failed, bootstrap: true });
          return false;
        }
        if (loaded === "locked") {
          setIdle({ locked: true, busy: false, error: en.idleUnlockFailed, bootstrap: true });
          return false;
        }
        bootstrapPending = false;
        for (const listener of sourceListeners) listener();
        notifyJobs();
      }
      setIdle({ locked: false, busy: false, error: "" });
      const pending = lockedWaiters.splice(0, lockedWaiters.length);
      for (const item of pending) {
        void call(item.message).then(item.resolve, item.reject);
      }
      return true;
    },
    dismissIdleLock() {
      setIdle({ locked: false, busy: false, error: "", ...(bootstrapPending ? { bootstrap: true } : {}) });
      const pending = lockedWaiters.splice(0, lockedWaiters.length);
      for (const item of pending) {
        item.reject(new Error(en.failed));
      }
    },
    reopenIdleLock() {
      setIdle({ locked: true, busy: false, error: "", ...(bootstrapPending ? { bootstrap: true } : {}) });
    },
    async jobStatus(id: string): Promise<BundleJobStatus | null> {
      if (!JOB_ID_RE.test(id)) throw new Error(en.failed);
      const body = successful(await call({ type: "admin/job", job: id }));
      return parseBundleJobStatus(body.job);
    },
    async downloadBundle(node: string, jobId: string): Promise<DownloadedBundle> {
      known(node);
      if (!JOB_ID_RE.test(jobId)) throw new Error(en.failed);
      if (send === webAdminMessage) {
        return webDownloadBundle(node, jobId);
      }
      const body = successful(await send({ type: "admin/bundleDownload", node, job: jobId }));
      if (body.ok !== true || typeof body.bytesBase64 !== "string") throw new Error(en.failed);
      const bytes = decodeBase64Bytes(body.bytesBase64);
      if (bytes.byteLength < 2 || bytes[0] !== 0x1f || bytes[1] !== 0x8b) throw new Error(en.failed);
      const fallback = `ragon-support-${node.replace(/[^A-Za-z0-9._-]/g, "_")}-${jobId}.tar.gz`;
      const fileName =
        typeof body.fileName === "string" && SAFE_BUNDLE_NAME_RE.test(body.fileName)
          ? body.fileName
          : fallback;
      return { fileName, bytes };
    },
  };
}
