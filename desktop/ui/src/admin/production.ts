import policyFile from "../../../../ragon-rs/web/policy.json";
import { POLICY, adminEffective, clearsField, vetAdminInputs } from "../../../shared/policy";
import { catalogueText, type Area } from "./english";
import { messageLogRequest } from "./pages/messageLog/messageLog";
import { AUTHORITY_HEADER, named, reported, WEB_HEADER, type Authority } from "./pages/nodes/authority/authority";
import { night as nightText } from "./pages/night/english";
import { storageText } from "./pages/storage/english";
import { POWER_ACTIONS, SERVER_RUNS_POWER } from "./pages/power/powerFlow";
import { powerText } from "./pages/power/text";
import { usageText } from "./pages/usage/text";
import { settingsEn } from "./pages/settings/strings";
import { placementText } from "./pages/placement/text";
import { moveText } from "./pages/nodes/move/text";
import { readMoveJob } from "./pages/nodes/move/moveFlow";
import { tableText } from "./pages/nodes/table/text";
import { pairingApi } from "./pages/nodes/pairing/api";
import { en } from "./english";
import { ADMIN_ROUTES, type AdminRoute, type OperationId } from "./generated/routes";
import { restRequest } from "./restRequest";
import { helpEn } from "./help/helpText";
import { accountsText } from "./pages/accounts/english";
import { signinText } from "./pages/signin/english";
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
  ADMIN_KEY_MINT,
  ADMIN_KEY_SCOPES,
  adminKeyMintAction,
  isKeysActionId,
  keysActions,
  registerKeysHelp,
} from "./pages/keys/keys";
import { fleetRunAction, tagActions } from "./pages/dashboard/tagActions";
import { serverActions } from "./pages/server/serverActions";
import { jobsText } from "./pages/jobs/english";
import {
  humanActionLabel,
  isJobActive,
  NO_CANCEL_ACTIONS,
  parseJobRecord,
} from "./pages/jobs/jobs";
import type { Action, AskMode, AdminOperationState, AdminOperationStatus, AdminTransport, AskCancelReceipt, AskCancelResult, AskCancelState, AskCancelTarget, AskFleetMember, AskPageInput, AskRefusal, AskReview, AskReviewRequest, IdleLockState, Inputs, Job, JobState, NodeInfo, Request, Result, StepUpRequired } from "./transport";
import { ASK_ACTIONS_IN_APP, ASK_MODELS_CATALOGUE_IN_APP } from "./askSwitch";
import { accountToken, AdminAnswerError, AdminRunOutcomeUnknown, AskAdvisorError, AskModeUnknownError, InsecureOriginError, isAskActing } from "./transport";
import { pairingRequest, sendOnV1, stepUpRequest, withBools, withLegacyConfirm } from "./v1Send";

registerSidecarsHelp(helpEn);
registerKeysHelp(helpEn);

type ObjectValue = Record<string, unknown>;
type AdminMessage = { type: string } & ObjectValue;
/** `retryAfter`: the Retry-After header in seconds, on the Ask routes' answers. */
type Answer = { status: number; body: unknown; retryAfter?: number; lost?: true };
type Send = (message: AdminMessage) => Promise<Answer>;

function object(value: unknown): ObjectValue {
  if (value === null || typeof value !== "object" || Array.isArray(value)) throw new Error(en.failed);
  return value as ObjectValue;
}

const POLICY_ACTIONS = (policyFile.adminActions.actions as unknown as Record<
  string,
  { risk?: string; inputs?: Record<string, unknown>; inherit?: string | boolean; when?: { field: string; equals?: unknown; risk?: string }[] }
>);

function sortJsonValue(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(sortJsonValue);
  if (value !== null && typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const key of Object.keys(value as Record<string, unknown>).sort()) {
      out[key] = sortJsonValue((value as Record<string, unknown>)[key]);
    }
    return out;
  }
  return value;
}

function canonicalizeActionInputs(action: string, inputs: ObjectValue): ObjectValue {
  const next: ObjectValue = { ...inputs };
  const entry = Object.hasOwn(POLICY_ACTIONS, action) ? POLICY_ACTIONS[action] : undefined;
  if (entry?.inputs) {
    for (const [name, spec] of Object.entries(entry.inputs)) {
      if (spec === "bool" && !Object.hasOwn(next, name)) {
        next[name] = false;
      }
    }
  }
  if (typeof next.action === "string" && Object.hasOwn(POLICY_ACTIONS, next.action) && next.inputs && typeof next.inputs === "object" && !Array.isArray(next.inputs)) {
    next.inputs = canonicalizeActionInputs(next.action, next.inputs as ObjectValue);
  }
  return sortJsonValue(next) as ObjectValue;
}

function isDestructiveCatalogueCall(action: string, inputs: ObjectValue): boolean {
  const route: AdminRoute | undefined = Object.hasOwn(ADMIN_ROUTES, action) ? ADMIN_ROUTES[action as OperationId] : undefined;
  if (route?.destructive === true) return true;
  const entry = Object.hasOwn(POLICY_ACTIONS, action) ? POLICY_ACTIONS[action] : undefined;
  if (!entry) return false;
  if (entry.inherit && typeof inputs.action === "string" && inputs.inputs && typeof inputs.inputs === "object" && !Array.isArray(inputs.inputs)) {
    return isDestructiveCatalogueCall(inputs.action, inputs.inputs as ObjectValue);
  }
  if (entry.risk === "danger") return true;
  if (Array.isArray(entry.when)) {
    for (const rule of entry.when) {
      if (rule.risk === "danger" && Object.hasOwn(inputs, rule.field) && (rule.equals === undefined || inputs[rule.field] === rule.equals)) {
        return true;
      }
    }
  }
  return false;
}

/** The Ask messages and the official operations they name: the box's answers and reference, the page's reviews. */
const ASK_MESSAGES = new Map<string, "askAdmin" | "adminReference" | "askReview" | "askCancel">([
  ["admin/v1/askAdmin", "askAdmin"], ["admin/v1/adminReference", "adminReference"],
  ["admin/v1/askReview", "askReview"], ["admin/v1/askCancel", "askCancel"],
]);

/** Retry-After as whole seconds; an HTTP date or anything else is left out (the box then waits its default). */
function retryAfterSeconds(header: string | null): number | undefined {
  return header !== null && /^\d{1,6}$/.test(header.trim()) ? Number(header.trim()) : undefined;
}

async function v1Fetch(built: ReturnType<typeof restRequest>, token: string | null): Promise<Answer> {
  const headers: Record<string, string> = { ...built.headers, Accept: "application/json" };
  if (token) headers.Authorization = `Bearer ${token}`;
  const reply = await fetch(built.url, {
    method: built.method,
    headers,
    ...(built.body !== undefined ? { body: built.body } : {}),
    credentials: "same-origin",
    cache: "no-store",
    redirect: "error",
  });
  const body: unknown = reply.headers.get("content-type")?.includes("application/json") ? await reply.json() : null;
  return { status: reply.status, body };
}

// A same-origin POST carries the browser's own Origin. Reviewed Ask operations and assistant
// review/step-up endpoints call only the generated v1 routes.
export async function webAdminMessage({ type, ...fields }: AdminMessage): Promise<Answer> {
  const token = await accountToken();

  const askOperation = ASK_MESSAGES.get(type);
  if (askOperation) {
    const built = restRequest({ operation: askOperation, inputs: fields });
    const headers: Record<string, string> = { ...built.headers, Accept: "application/json" };
    if (token) headers.Authorization = `Bearer ${token}`;
    const reply = await fetch(built.url, {
      method: built.method,
      headers,
      ...(built.body !== undefined ? { body: built.body } : {}),
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
    });
    const body: unknown = reply.headers.get("content-type")?.includes("application/json") ? await reply.json() : null;
    const retryAfter = retryAfterSeconds(reply.headers.get("retry-after"));
    return { status: reply.status, body, ...(retryAfter !== undefined && { retryAfter }) };
  }

  if (type === "admin/v1/operation" && typeof fields.node === "string" && typeof fields.job === "string") {
    const built = restRequest({
      operation: "getOperation",
      node: fields.node,
      params: { id: fields.job },
    });
    const headers: Record<string, string> = { ...built.headers, Accept: "application/json" };
    if (token) headers.Authorization = `Bearer ${token}`;
    const reply = await fetch(built.url, {
      method: built.method,
      headers,
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
    });
    const body: unknown = reply.headers.get("content-type")?.includes("application/json") ? await reply.json() : null;
    return { status: reply.status, body };
  }

  if (type === "admin/v1/operations" && typeof fields.node === "string") {
    const built = restRequest({
      operation: "operations",
      node: fields.node,
      inputs: { pageSize: 200, ...(typeof fields.state === "string" && { state: fields.state }), ...(typeof fields.pageToken === "string" && { pageToken: fields.pageToken }) },
    });
    return v1Fetch(built, token);
  }

  if (type === "admin/v1/operationLog" && typeof fields.node === "string" && typeof fields.job === "string") {
    return v1Fetch(restRequest({ operation: "operationLog", node: fields.node, params: { id: fields.job }, inputs: { pageSize: 200, ...(typeof fields.after === "string" && { after: fields.after }) } }), token);
  }

  if (type === "admin/v1/traces" && typeof fields.node === "string" && typeof fields.days === "number") {
    return v1Fetch(restRequest({ operation: "localTraces", node: fields.node, inputs: { days: fields.days } }), token);
  }

  if (type === "admin/v1/trace" && typeof fields.node === "string" && typeof fields.trace === "string") {
    return v1Fetch(restRequest({ operation: "localTrace", node: fields.node, params: { id: fields.trace } }), token);
  }

  if (type === "admin/v1/messageLog" && typeof fields.node === "string" && typeof fields.after === "number" && typeof fields.limit === "number") {
    return v1Fetch(restRequest({ operation: "messageLog", node: fields.node, inputs: { after: fields.after, limit: fields.limit } }), token);
  }

  if (type === "admin/v1/cancel" && typeof fields.node === "string" && typeof fields.job === "string" && typeof fields.nonce === "string") {
    return v1Fetch(restRequest({ operation: "cancelOperation", node: fields.node, params: { id: fields.job }, nonce: fields.nonce }), token);
  }

  const pairing = pairingRequest(type, fields);
  if (pairing) return v1Fetch(pairing, token);

  if (type === "admin/v1/unlock") {
    const built = restRequest({ operation: "unlock", inputs: fields });
    const headers: Record<string, string> = { ...built.headers, Accept: "application/json" };
    if (token) headers.Authorization = `Bearer ${token}`;
    const reply = await fetch(built.url, {
      method: built.method,
      headers,
      ...(built.body !== undefined ? { body: built.body } : {}),
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
    });
    const body: unknown = reply.headers.get("content-type")?.includes("application/json") ? await reply.json() : null;
    return { status: reply.status, body };
  }

  const match = /^admin\/(catalogue|nodes|pick|run|stepUp|cancel|job|jobs)$/.exec(type);
  if (!match) throw new Error(en.failed);
  const verb = match[1];

  if (verb === "stepUp") {
    const built = stepUpRequest(fields);
    const headers: Record<string, string> = { ...built.headers, Accept: "application/json" };
    if (token) headers.Authorization = `Bearer ${token}`;
    const reply = await fetch(built.url, {
      method: built.method,
      headers,
      ...(built.body !== undefined ? { body: built.body } : {}),
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
    });
    const body: unknown = reply.headers.get("content-type")?.includes("application/json") ? await reply.json() : null;
    return { status: reply.status, body };
  }

  if (verb === "job" && typeof fields.node === "string" && typeof fields.job === "string") {
    const built = restRequest({
      operation: "getOperation",
      node: fields.node,
      params: { id: fields.job },
    });
    const headers: Record<string, string> = { ...built.headers, Accept: "application/json" };
    if (token) headers.Authorization = `Bearer ${token}`;
    const reply = await fetch(built.url, {
      method: built.method,
      headers,
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
    });
    const body: unknown = reply.headers.get("content-type")?.includes("application/json") ? await reply.json() : null;
    return { status: reply.status, body };
  }

  if (verb === "run" && (typeof fields.ask === "string" || fields.action === "audit.search")) {
    const action = String(fields.action ?? "");
    const node = String(fields.node ?? "");
    if (!Object.hasOwn(ADMIN_ROUTES, action)) throw new Error(en.failed);
    const route = ADMIN_ROUTES[action as OperationId];
    const isRead = route.method === "GET";
    const rawInputs = fields.inputs && typeof fields.inputs === "object" && !Array.isArray(fields.inputs)
      ? (fields.inputs as ObjectValue)
      : {};
    const canonicalInputs = canonicalizeActionInputs(action, rawInputs);
    const confirmOption = isRead
      ? false
      : typeof fields.confirmTarget === "string" && fields.confirmTarget.length > 0
        ? fields.confirmTarget
        : isDestructiveCatalogueCall(action, canonicalInputs);
    const built = restRequest({
      operation: action as OperationId,
      node,
      inputs: canonicalInputs,
      ...(!isRead && typeof fields.nonce === "string" ? { nonce: fields.nonce } : {}),
      ...(!isRead && typeof fields.stepUp === "string" ? { stepUp: fields.stepUp } : {}),
      ...(confirmOption ? { confirm: confirmOption } : {}),
      ...(typeof fields.ask === "string"
        ? {
            review: {
              ticket: fields.ask,
              ...(!isRead && typeof fields.confirm === "string" ? { phrase: fields.confirm } : {}),
            },
          }
        : {}),
    });
    const headers: Record<string, string> = { ...built.headers, Accept: "application/json" };
    if (token) headers.Authorization = `Bearer ${token}`;
    const reply = await fetch(built.url, {
      method: built.method,
      headers,
      ...(built.body !== undefined ? { body: built.body } : {}),
      credentials: "same-origin",
      cache: "no-store",
      redirect: "error",
    });
    const body: unknown = reply.headers.get("content-type")?.includes("application/json") ? await reply.json() : null;
    return { status: reply.status, body };
  }

  const headers: Record<string, string> = { "Content-Type": "application/json", Accept: "application/json" };
  if (token) headers.Authorization = `Bearer ${token}`;
  const answer = async (url: string, init: RequestInit): Promise<Answer> => {
    let status: number | undefined;
    try {
      const reply = await fetch(url, { ...init, credentials: "same-origin", cache: "no-store", redirect: "error" });
      status = reply.status;
      const body: unknown = reply.headers.get("content-type")?.includes("application/json") ? await reply.json() : null;
      return { status, body };
    } catch (error) {
      if (verb === "run" && (status === undefined || status < 400)) throw new AdminRunOutcomeUnknown();
      throw error;
    }
  };
  const onV1 = sendOnV1(type, fields, request => answer(request.url, {
    method: request.method,
    headers: { Accept: "application/json", ...(token && { Authorization: `Bearer ${token}` }), ...request.headers },
    body: request.body,
  }));
  return onV1 ?? answer(`/api/admin/${match[1]}`, { method: "POST", headers, body: JSON.stringify(match[1] === "run" ? withLegacyConfirm(fields) : fields) });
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

// The page's own server names the address its certificate covers; the address the page was opened
// with (a relay's, a forward's) is never used for it.
export async function webAuthority(): Promise<Authority> {
  const reply = await fetch("/ragon/v1/ca.pem", { cache: "no-store", redirect: "error" });
  if (reply.status !== 200 && reply.status !== 404) throw new Error(en.failed);
  return {
    pem: reply.status === 200 ? await reply.text() : null,
    web: reported(reply.headers.get(WEB_HEADER)),
    ...named(reply.headers.get(AUTHORITY_HEADER)),
  };
}

async function webDownloadBundle(node: string, jobId: string): Promise<DownloadedBundle> {
  if (!JOB_ID_RE.test(jobId)) throw new Error(en.failed);
  const token = await accountToken();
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
  if (status < 200 || status >= 300) {
    const object = body !== null && typeof body === "object" ? body as ObjectValue : undefined;
    // The unversioned routes say it in `refused`; the v1 envelope says it in `error.code`.
    const code = (object?.error as ObjectValue | undefined)?.code;
    const reason = typeof object?.refused === "string" ? object.refused : typeof code === "string" ? code : undefined;
    throw new AdminAnswerError(en.failed, status, object?.needsPassword === true || reason === "no_password", reason,
      errorMessage(body, "") || undefined);
  }
  return object(body);
}

/** The node took the change but has no result for it: v1 and the unversioned route each carry the code in their own place. */
function unconfirmed(body: unknown): boolean {
  const said = body as { code?: unknown; error?: { code?: unknown } | null; result?: { refused?: unknown } | null } | null;
  return [said?.code, said?.error?.code, said?.result?.refused].includes("outcome_unconfirmed");
}

function errorMessage(body: unknown, fallback: string): string {
  if (body !== null && typeof body === "object" && !Array.isArray(body)) {
    // v1 refusals are {error: {code, message}}; the older routes answer {error: "..."}.
    const raw = (body as ObjectValue).error;
    const text = raw !== null && typeof raw === "object" ? (raw as ObjectValue).message : raw;
    if (typeof text === "string" && text.trim()) return text.trim();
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

const UPLOAD_KIND_RE = /^upload:([^:]+):(\d+)$/;
const BASE64_WIRE_RE = /^[A-Za-z0-9+/]*={0,2}$/;
const CONTROL_WIRE_RE = /[\u0000-\u001f\u007f]/;

function encodeBase64Bytes(bytes: Uint8Array): string {
  const chunk = 0x8000;
  const parts: string[] = [];
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    parts.push(String.fromCharCode(...bytes.subarray(offset, offset + chunk)));
  }
  return btoa(parts.join(""));
}

function validateUploadWire(declaredKind: string, envelope: { name: string; type: string; size: number; data: string }): void {
  const match = UPLOAD_KIND_RE.exec(declaredKind);
  if (!match) throw new Error(en.failed);
  const [, wanted, mostRaw] = match;
  const most = Number(mostRaw);
  const nameLength = [...envelope.name].length;
  if (
    nameLength < 1 ||
    nameLength > 256 ||
    CONTROL_WIRE_RE.test(envelope.name) ||
    envelope.name.includes("/") ||
    envelope.name.includes("\\") ||
    envelope.name === "." ||
    envelope.name === ".." ||
    envelope.type !== wanted
  ) {
    throw new Error(en.failed);
  }
  if (!Number.isInteger(envelope.size) || envelope.size < 0 || envelope.size > most) throw new Error(en.failed);
  if (envelope.data.length % 4 !== 0 || !BASE64_WIRE_RE.test(envelope.data)) throw new Error(en.failed);
  const padding = envelope.data.length - envelope.data.replace(/=+$/, "").length;
  if ((envelope.data.length / 4) * 3 - padding !== envelope.size) throw new Error(en.failed);
}

async function encodeInputs(inputs: Inputs, declaredInputs?: Record<string, string | string[]>): Promise<ObjectValue> {
  return Object.fromEntries(await Promise.all(Object.keys(inputs).sort().map(async key => {
    const value = inputs[key];
    if (Array.isArray(value) || typeof value !== "object") return [key, value];
    if (!(value instanceof File)) {
      return [key, value];
    }
    const rawKind = declaredInputs && Object.hasOwn(declaredInputs, key) ? declaredInputs[key] : undefined;
    const declared = typeof rawKind === "string" ? rawKind.replace(/\?$/, "") : "";
    const match = UPLOAD_KIND_RE.exec(declared);
    if (!match) throw new Error(en.failed);
    const bytes = new Uint8Array(await value.arrayBuffer());
    if (bytes.byteLength !== value.size) throw new Error(en.failed);
    const envelope = { data: encodeBase64Bytes(bytes), name: value.name, size: bytes.byteLength, type: match[1] };
    validateUploadWire(declared, envelope);
    return [key, envelope];
  })));
}

const HOST_NAME_RE = /^(?=.{1,253}$)[a-z0-9-]{1,63}(\.[a-z0-9-]{1,63})+$/;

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
      ...(node.id === answer.primary && Array.isArray(answer.publicSignInCounts) && answer.publicSignInCounts.length === 2 &&
          answer.publicSignInCounts.every((value) => Number.isSafeInteger(value) && value >= 0)
        ? { publicSignInCounts: answer.publicSignInCounts as [number, number] } : {}),
      ...(typeof answer.publicCertificateWarning === "string" && answer.publicCertificateWarning.length <= 1024
        ? { publicCertificateWarning: answer.publicCertificateWarning } : {}),
      ...(typeof answer.publicPage === "string" && HOST_NAME_RE.test(answer.publicPage) ? { publicPage: answer.publicPage } : {}),
      state,
      ...(cap ? { hasSource: cap.hasSource, sources: { codex: cap.codex, desktop: cap.desktop } } : {}),
    };
  });
}

// What concerns the whole fleet goes to the primary, so it is offered only when the node names which one that is.
const FLEET_WIDE_RE = /^(fleet|placement|admin\.key|chat\.group|node\.(user|group|sso|signing-key))\.|^node\.(add|remove|migrate|primary|drain|undrain|upgrade)$/;
/** Actions only the primary has: offered on it, and sent to it, alone. */
const ONLY_PRIMARY = new Set(["placement.show", "placement.set", "node.drain", "node.undrain", "node.upgrade", "node.primary",
  "fleet.nodes", "fleet.run", "fleet.cap.set", "fleet.user-cap.set"]);
const onlyPrimary = (action: string): boolean => ONLY_PRIMARY.has(action) || action.startsWith("chat.group.");
/** The lists the primary answers for the fleet: of its accounts and groups, and of the admin keys it revokes. */
const primaryList = (list: string): boolean => list === "admin.keys" || FLEET_WIDE_RE.test(list);
/** True for what the primary does for other nodes too: the ids above, and an action on a list of nodes (a backup, an
 * update) unless it names only the node it is sent to; with no list it takes them all. */
function fleetWide(action: string, node: string, inputs: Inputs | ObjectValue = {}): boolean {
  if (FLEET_WIDE_RE.test(action)) return true;
  if (!Object.hasOwn(POLICY.adminActions.actions, action)) return false;
  if (POLICY.adminActions.actions[action].inputs.nodes !== "list:pick:node.list?") return false;
  const named = inputs.nodes;
  return !(Array.isArray(named) && named.length === 1 && named[0] === node);
}

// The shared shell renders forms only for actions with their own presentation. The
// catalogue remains authoritative for which action ids are available on this primary.
const mountedActions: Action[] = [
  { id: "services.restart", area: "services", label: powerText.restart, risk: "risky",
    inputs: { service: { label: powerText.service, kind: "pick:node.services" }, node: { label: en.node, kind: "pick:node.list" } },
    effect: (node, inputs) => powerText.restartEffect(String(inputs.service), node), command: () => "" },
  { id: "night.status", area: "night", label: nightText.title, risk: "read", inputs: {}, effect: () => nightText.title, command: () => "" },
  { id: "night.enable", area: "night", label: nightText.enableHours, risk: "change", inputs: {}, effect: () => nightText.enableHours, command: () => "" },
  { id: "night.pause", area: "night", label: nightText.pause, risk: "change", inputs: {}, effect: () => nightText.pause, command: () => "" },
  { id: "night.resume", area: "night", label: nightText.resume, risk: "change", inputs: {}, effect: () => nightText.resume, command: () => "" },
  { id: "storage.usage", area: "storage", label: storageText.usageTitle, risk: "read", inputs: {}, effect: () => storageText.usageTitle, command: () => "" },
  { id: "storage.clean", area: "storage", label: storageText.cleanTitle, risk: "change", inputs: {}, effect: (node, inputs) => en.cleanEffect(String(inputs.kind), node), command: () => "" },
  { id: "node.reboot", area: "services", label: powerText.reboot, risk: "danger", inputs: {}, cuts: true, effect: (node, inputs) => powerText.effect(powerText.reboot, node, inputs.force === true), command: () => "" },
  { id: "node.shutdown", area: "services", label: powerText.shutdown, risk: "danger", inputs: {}, cuts: true, effect: (node, inputs) => powerText.effect(powerText.shutdown, node, inputs.force === true), command: () => "" },
];

const usage: Action = {
  id: "node.user.usage", area: "usage", label: usageText.title, risk: "read", inputs: {},
  effect: () => usageText.scope, command: () => "",
};

const settingsActions: Action[] = [
  { id: "settings.get", area: "settings", label: settingsEn.title, risk: "read", inputs: {}, effect: () => settingsEn.title, command: () => "" },
  { id: "settings.set", area: "settings", label: settingsEn.save, risk: "change", inputs: {}, effect: () => settingsEn.save, command: () => "" },
];

const nodePages: Action[] = [
  { id: "node.primary", area: "nodes", label: moveText.title, risk: "danger", inputs: {}, cuts: true, effect: () => moveText.title, command: () => "" },
  { id: "fleet.nodes", area: "nodes", label: tableText.title, risk: "read", inputs: {}, effect: () => tableText.title, command: () => "" },
  { id: "fleet.cap.set", area: "nodes", label: tableText.cap, risk: "change", inputs: { node: { label: en.node, kind: "pick:node.list" }, cap: { label: tableText.cap, kind: "int:1..100000?" } },
    effect: (node, inputs) => tableText.capNode(String(inputs.node ?? node)), command: () => "" },
  { id: "fleet.user-cap.set", area: "nodes", label: tableText.userCap, risk: "change", inputs: { cap: { label: tableText.userCap, kind: "int:1..100000?" } },
    effect: () => tableText.userCap, command: () => "" },
  { id: "placement.show", area: "nodes", label: placementText["admin.placement.nodes"], risk: "read", inputs: {},
    effect: () => placementText["admin.placement.title"], command: () => "" },
  { id: "placement.set", area: "nodes", label: placementText["admin.placement.save"], risk: "change", inputs: {},
    effect: () => placementText["admin.placement.title"], command: () => "" },
  { id: "node.drain", area: "nodes", label: placementText["admin.placement.drain"], risk: "risky", inputs: { name: { label: en.node, kind: "pick:node.list" } },
    effect: (node, inputs) => placementText["admin.placement.drainConfirm"](String(inputs.name ?? node)), command: () => "" },
  { id: "node.undrain", area: "nodes", label: placementText["admin.placement.undrain"], risk: "risky", inputs: { name: { label: en.node, kind: "pick:node.list" } },
    effect: (node, inputs) => placementText["admin.placement.undrainConfirm"](String(inputs.name ?? node)), command: () => "" },
  { id: "node.upgrade", area: "nodes", label: tableText.pair, risk: "change", inputs: { name: { label: en.node, kind: "pick:node.list" } },
    effect: (node, inputs) => tableText.pairNode(String(inputs.name ?? node)), command: () => "" },
];

const summary: Action = {
  id: "dashboard.summary", area: "dashboard", label: en.summary, risk: "read", inputs: {},
  effect: node => en.page(en.summary, node), command: () => "ragon-admin status",
};

const groupActions: Action[] = [
  ["allow", en.groupAllow], ["disallow", en.groupDisallow], ["list", en.groupList],
  ["member-add", en.groupMemberAdd], ["member-remove", en.groupMemberRemove],
  ["member-list", en.groupMemberList],
].map(([verb, label]) => {
  const inputs: Action["inputs"] = {
    messenger: { label: en.groupMessenger, kind: ["telegram", "discord", "matrix", "signal"] },
  };
  if (verb !== "list") inputs.group = { label: en.groupId, kind: "text:160" };
  if (verb === "member-add" || verb === "member-remove") inputs.user = { label: en.groupMember, kind: "text:160" };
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
    effect: (node, inputs) => `${backupsText.restoreEffect(String(inputs.backup), node)} ${backupsText.restorePrimary}`, command: () => "" },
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
      userId: { label: accountsText.accountId, kind: "text:32?" },
      setAside: { label: accountsText.setAsideHeading, kind: "one:give|drop?" },
      sessions: { label: accountsText.maxSessions, kind: "int:0..64?" },
      tokensPerDay: { label: accountsText.maxTokens, kind: "int:0..100000000?" } },
    effect: (node, inputs) => (inputs.setAside === "give" ? accountsText.setAsideGiveEffect
      : inputs.setAside === "drop" ? accountsText.setAsideDropEffect
      : accountsText.limitsEffect)(String(inputs.name ?? ""), node), command: () => "" },
  { id: "node.group.set", area: "accounts", label: accountsText.saveGroup, risk: "change",
    inputs: { group: { label: accountsText.groupName, kind: "name" },
      members: { label: accountsText.groupMembers, kind: "list:pick:node.user.list?" },
      memberIds: { label: accountsText.memberIds, kind: "list:text:32?" },
      expectedMembers: { label: accountsText.groupExpectedMembers, kind: "text:17501?" },
      sessions: { label: accountsText.groupSessions, kind: "int:0..64?" },
      tokensPerDay: { label: accountsText.groupTokens, kind: "int:0..100000000?" } },
    effect: (node, inputs) => [accountsText.groupSetEffect(String(inputs.group ?? ""), node),
      clearsField("node.group.set", "members", inputs.members) && accountsText.groupClearsMembers,
      clearsField("node.group.set", "sessions", inputs.sessions) && accountsText.groupClearsSessions,
      clearsField("node.group.set", "tokensPerDay", inputs.tokensPerDay) && accountsText.groupClearsTokens,
    ].filter(Boolean).join(" "), command: () => "" },
  { id: "node.group.remove", area: "accounts", label: accountsText.removeGroup, risk: "risky",
    inputs: { group: { label: accountsText.groupName, kind: "pick:node.group.list" } },
    effect: (node, inputs) => accountsText.groupRemoveEffect(String(inputs.group ?? ""), node), command: () => "" },
  { id: "node.user.promote", area: "accounts", label: accountsText.promote, risk: "danger",
    inputs: { name: { label: en.name, kind: "pick:node.user.list" } },
    effect: (node, inputs) => accountsText.promoteEffect(String(inputs.name ?? ""), node), command: () => "" },
  { id: "node.user.demote", area: "accounts", label: accountsText.demote, risk: "danger",
    inputs: { name: { label: en.name, kind: "pick:node.user.list" } },
    effect: (node, inputs) => accountsText.demoteEffect(String(inputs.name ?? ""), node, false), command: () => "" },
  { id: "node.user.unlock", area: "accounts", label: accountsText.unlock, risk: "danger",
    inputs: { name: { label: en.name, kind: "pick:node.user.list" } },
    effect: (node, inputs) => accountsText.unlockEffect(String(inputs.name ?? ""), node), command: () => "" },
];

const signinRead = (id: string): Action =>
  ({ id, area: "accounts", label: signinText.title, risk: "read", inputs: {},
    effect: node => en.page(signinText.title, node), command: () => "" });

const person = { name: { label: en.name, kind: "pick:node.user.list" } };

const signinActions: Action[] = [
  signinRead("node.sso.show"), signinRead("node.sso.preview"), signinRead("node.sso.links"), signinRead("node.sso.denied"),
  { id: "node.sso.mode", area: "accounts", label: signinText.switchMode, risk: "danger",
    inputs: { mode: { label: signinText.modeChoice, kind: ["off", "optional", "required"] },
      acknowledge: { label: signinText.acknowledge, kind: "bool?" } },
    effect: (node, inputs) => signinText.modeEffect(String(inputs.mode ?? ""), node), command: () => "" },
  { id: "node.sso.set", area: "accounts", label: signinText.stage, risk: "danger",
    inputs: { label: { label: signinText.providerLabel, kind: "text?" }, issuer: { label: signinText.issuer, kind: "text?" },
      clientId: { label: signinText.clientId, kind: "text?" }, webOrigin: { label: signinText.webOrigin, kind: "text?" } },
    effect: node => signinText.stageEffect(node), command: () => "" },
  { id: "node.sso.secret", area: "accounts", label: signinText.secretReplace, risk: "danger",
    inputs: { secret: { label: signinText.secretLabel, kind: "secret" } },
    effect: node => signinText.secretEffect(node), command: () => "" },
  { id: "node.sso.endpoints", area: "accounts", label: signinText.discover, risk: "danger", inputs: {},
    effect: node => signinText.discoverEffect(node), command: () => "" },
  { id: "node.sso.approve", area: "accounts", label: signinText.approve, risk: "danger", inputs: {},
    effect: node => signinText.approveEffect(node), command: () => "" },
  { id: "node.sso.test", area: "accounts", label: signinText.test, risk: "danger", inputs: {},
    effect: node => signinText.testEffect(node), command: () => "" },
  { id: "node.sso.temp-password", area: "accounts", label: signinText.tempPassword, risk: "danger", inputs: person,
    effect: (node, inputs) => signinText.tempPasswordEffect(String(inputs.name ?? ""), node), command: () => "" },
  { id: "node.sso.approve-link", area: "accounts", label: signinText.approveLink, risk: "danger", inputs: person,
    effect: (node, inputs) => signinText.approveLinkEffect(String(inputs.name ?? ""), node), command: () => "" },
  signinRead("node.sso.recheck.status"), signinRead("node.sso.password-policy"), signinRead("node.signing-key.status"),
  { id: "node.sso.recheck.now", area: "accounts", label: signinText.runNow, risk: "danger",
    inputs: { name: { label: signinText.checkPerson, kind: "pick:node.user.list?" } },
    effect: (node, inputs) => signinText.runNowEffect(String(inputs.name ?? ""), node), command: () => "" },
  { id: "node.sso.recheck.interval", area: "accounts", label: signinText.setInterval, risk: "danger",
    inputs: { hours: { label: signinText.intervalLabel, kind: "int:1..24" } },
    effect: (node, inputs) => signinText.intervalEffect(String(inputs.hours ?? ""), node), command: () => "" },
  { id: "node.sso.recheck.confirm", area: "accounts", label: signinText.holdConfirm, risk: "danger", inputs: {},
    effect: node => signinText.holdConfirmEffect(node), command: () => "" },
  { id: "node.sso.recheck.release", area: "accounts", label: signinText.holdRelease, risk: "danger", inputs: {},
    effect: node => signinText.holdReleaseEffect(node), command: () => "" },
  { id: "node.sso.recheck.on", area: "accounts", label: signinText.recheckOn, risk: "danger", inputs: {},
    effect: node => signinText.recheckOnEffect(node), command: () => "" },
  { id: "node.sso.recheck.off", area: "accounts", label: signinText.recheckOff, risk: "danger",
    inputs: { reason: { label: signinText.offReason, kind: "text" } },
    effect: node => signinText.recheckOffEffect(node), command: () => "" },
  { id: "node.signing-key.rotate", area: "accounts", label: signinText.rotate, risk: "danger",
    inputs: { acknowledgeOldMembers: { label: signinText.acknowledgeMembers, kind: "bool?" } },
    effect: node => signinText.rotateEffect(node), command: () => "" },
  { id: "node.signing-key.rotate-and-retire", area: "accounts", label: signinText.rotateRetire, risk: "danger",
    inputs: { acknowledgeOldMembers: { label: signinText.acknowledgeMembers, kind: "bool?" } },
    effect: node => signinText.rotateRetireEffect(node), command: () => "" },
  { id: "node.signing-key.auto", area: "accounts", label: signinText.setAuto, risk: "danger",
    inputs: { days: { label: signinText.autoDays, kind: "text" }, reason: { label: signinText.autoReason, kind: "text?" } },
    effect: (node, inputs) => signinText.autoEffect(String(inputs.days ?? ""), node), command: () => "" },
  { id: "node.sso.clear-deny", area: "accounts", label: signinText.clearDeny, risk: "danger",
    inputs: { name: { label: en.name, kind: "name" } },
    effect: (node, inputs) => signinText.clearDenyEffect(String(inputs.name ?? ""), node), command: () => "" },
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

function onceValues(request: Request, raw: unknown): Record<string, string> | undefined {
  if (raw == null) return undefined;
  if (request.action === ADMIN_KEY_MINT) {
    const { key } = object(raw);
    return typeof key === "string" && key ? { key } : undefined;
  }
  if (!allowsOnce(request)) return undefined;
  return Object.fromEntries(Object.entries(object(raw)).filter(
    (entry): entry is [string, string] => typeof entry[1] === "string",
  ));
}

/** Every action the shell presents on a page (the Ask reference's page side reads this list). */
export const presentedActions = (): Action[] =>
  [summary, ...groupActions, ...backupActions, ...accountsActions, ...signinActions, ...forgeActions, ...developerActions, ...hostActions, ...sidecarsActions, ...keysActions, ...mountedActions, ...serverActions, usage, ...settingsActions, ...nodePages];
// The API chooses what is offered. Input types and conditional risk come from the same
// release catalogue as the transport validators, never from a generated command line.
const families: Readonly<Record<string, Area>> = {
  model: "models", "main-model": "models", "diffusion-model": "models", clear: "models",
  node: "nodes", placement: "nodes", remote: "remote", chat: "messengers", matrix: "messengers",
  signal: "messengers", update: "updates", monitor: "monitor", services: "services",
  adapter: "adapters", gmail: "mail", index: "mail",
};
// The dedicated Power page owns the helper and running-job checks for these actions.
const powerIds = POWER_ACTIONS;

// Identify the affected object for the confirmation button. The step-up proof belongs to the selected node.
const subjectFields: Record<string, string> = {
  "node.remove": "name", "node.promote": "name", "node.power-cycle": "name", "node.start": "name", "node.stop": "name",
  "node.drain": "name", "node.undrain": "name", "node.upgrade": "name", "node.balancer.add": "name", "node.balancer.remove": "name",
  "node.cancel": "job", "node.migrate": "secondary", "node.primary": "primaryId", "remote.revoke": "peer",
  "adapter.remove": "name", "signal.remove": "name", "signal.stop": "name", "signal.trust": "identity",
  "chat.telegram.remove": "id", "update.roll": "nodes", "update.rollback": "nodes", "update.restart": "which",
  "services.restart": "service",
};

function formatChoices(value: string | string[], choiceLabel = (item: string) => item): string {
  return Array.isArray(value) ? value.map(choiceLabel).join(", ") : choiceLabel(value);
}

/** Catalogue forms that are always Ask destinations: the Nodes area's remove dialog (RQ-44.1) and the Models
 * area's main-model picker (spec §18.3 row 33). */
const ASK_CATALOGUE_FORMS: ReadonlySet<string> = new Set(["node.remove", "main-model.set"]);

export const askCatalogueFormIsTarget = (action: Pick<Action, "id" | "area">): boolean =>
  ASK_CATALOGUE_FORMS.has(action.id) || (action.area === "models" && ASK_MODELS_CATALOGUE_IN_APP);

/** The registered catalogue forms as the shell builds them from the released catalogue. */
export const askCatalogueForms = (): Action[] =>
  catalogueForms(POLICY_ACTIONS, presentedActions(), () => []).filter(askCatalogueFormIsTarget);

/** Models catalogue controls require the action to be offered by the selected node. */
export const isModelsCatalogueAction = (id: string): boolean =>
  families[id.split(".", 1)[0]] === "models" && !presentedActions().some(action => action.id === id);

function catalogueForms(offered: ObjectValue, presented: Action[], nodes: () => NodeInfo[]): Action[] {
  const nodeLabel = (id: string) => nodes().find(node => node.id === id)?.name ?? id;
  const existing = new Set(presented.map(action => action.id));
  const result: Action[] = [];
  for (const id of Object.keys(offered)) {
    if (existing.has(id) || powerIds.has(id) || id.startsWith("node.user.") || id.startsWith("node.group.")) continue;
    const area = families[id.split(".")[0]];
    const spec = POLICY.adminActions.actions[id];
    const label = catalogueText.actions[id];
    if (!area || !spec || !label || spec.risk !== object(offered[id]).risk) continue;
    const inputs: Action["inputs"] = {};
    for (const [name, kind] of Object.entries(spec.inputs)) {
      if (typeof kind === "string" || (Array.isArray(kind) && kind.every(v => typeof v === "string"))) {
        const choiceLabel = typeof kind === "string" && /^(?:list:)?pick:node\.list\??$/.test(kind) ? nodeLabel : undefined;
        inputs[name] = { label: catalogueText.fields[name], kind, choiceLabel };
      }
    }
    if (Object.keys(inputs).length !== Object.keys(spec.inputs).length || Object.values(inputs).some(input => !input.label)) continue;
    const pickLists = Object.values(inputs).flatMap(({ kind }) => {
      const match = typeof kind === "string" && /^(?:list:)?pick:([^?]+)\??$/.exec(kind);
      return match ? [match[1]] : [];
    });
    result.push({
      id, area, inputs, label, risk: spec.risk, cuts: spec.cuts || spec.when?.some(rule => rule.cuts),
      when: values => {
        const { risk } = adminEffective(id, values);
        return risk === "danger" || risk === "risky" ? risk : undefined;
      },
      catalogueForm: {
        unavailable: spec.planned ? catalogueText.planned : undefined,
        target: (node, values) => {
          const field = subjectFields[id];
          const chosen = values[field];
          if (typeof chosen === "string" || Array.isArray(chosen)) {
            return formatChoices(chosen, inputs[field].choiceLabel) || node.name;
          }
          return node.name;
        },
        validate: (values, picks) => {
          if (spec.oneOf && spec.oneOf.filter(group => group.some(field =>
            values[field] !== undefined && values[field] !== false)).length !== 1) {
            return catalogueText.exclusive(spec.oneOf.flat().map(field => inputs[field].label).join(", "));
          }
          try {
            vetAdminInputs(id, values, Object.fromEntries(pickLists.map(list => [list, picks(list)])));
            return null;
          } catch { return catalogueText.invalid; }
        },
      },
      effect: (node, values) => {
        const details = Object.entries(inputs).flatMap(([field, { label: fieldLabel, kind, choiceLabel }]) => {
          const value = values[field];
          if (value === undefined || typeof kind === "string" && (kind.startsWith("secret") || kind.startsWith("upload:"))) return [];
          const displayed = typeof value === "boolean" ? (value ? catalogueText.yes : catalogueText.no)
            : typeof value === "string" || Array.isArray(value) ? formatChoices(value, choiceLabel) : String(value);
          return [catalogueText.option(fieldLabel, displayed)];
        });
        return [catalogueText.effect(label, node), ...details].join(" ");
      },
      command: () => "",
    });
  }
  return result;
}

// Reads a locked page parks once however often they are asked; a change or a password is never merged.
const PARKED_READ = /^admin\/(?:v1\/(?:operations?|traces?)|nodes|catalogue|pick)$/;
function coalesceLockKey(message: AdminMessage): string | null {
  return PARKED_READ.test(message.type) ? JSON.stringify(message) : null;
}

export async function connectAdmin(sendRaw: Send, accounts: boolean): Promise<AdminTransport> {
  // Ask's mode on the node (`askMode` on the nodes answer): read at connect and before a review card sends;
  // any `ask_advisor` refusal also says the node is an advisor. Unknown is `advisor` (fail closed).
  let askMode: AskMode = "advisor";
  // The browser reads the public files and downloads itself; the app asks its bridge.
  const inBrowser = sendRaw === webAdminMessage;
  const askModeListeners = new Set<() => void>();
  const setAskMode = (next: AskMode) => {
    if (askMode === next) return;
    askMode = next;
    for (const listener of askModeListeners) listener();
  };
  // Every message leaves through here, the one place that calls the page's send (askSwitch.test.ts holds that): an
  // Ask message that acts or controls an action (isAskActing) never goes out of an app built without
  // ASK_ACTIONS_IN_APP, on any connection; with it, only while the node's last reading is `acting`, whatever path
  // sends it (a card, a page form, a replay after unlock).
  const send: Send = async message => {
    if (isAskActing(message) && !ASK_ACTIONS_IN_APP) throw new AskAdvisorError();
    if (isAskActing(message) && askMode !== "acting") throw new AskAdvisorError();
    const reply = await sendRaw(message);
    // The app's main process knows whether an action left it; what it throws never did.
    if (reply.lost) throw new AdminRunOutcomeUnknown();
    if (reply.status === 403 && object(reply.body).refused === "ask_advisor") setAskMode("advisor");
    return reply;
  };
  // The node's last answer to the nodes read: empty until it is read, with a stand-in to show behind the lock.
  let inventory: ObjectValue = {};
  let nodes: NodeInfo[] = [{ id: "primary", name: "Primary", state: "unknown" }];
  // Whether the primary is known is asked here at each use and never kept: an unlock may bring another inventory.
  const namedPrimary = (): string | null => nodes.find(node => node.id === inventory.primary)?.id ?? null;
  const requirePrimary = (): string => {
    const named = namedPrimary();
    if (named === null) throw new Error(en.primaryUnknown);
    return named;
  };
  // Refuses what was made for a primary that is not the one known now.
  const heldPrimary = (madeFor: string | null | undefined): void => {
    if (madeFor === undefined || madeFor === namedPrimary()) return;
    throw new Error(namedPrimary() === null ? en.primaryUnknown : en.failed);
  };
  // Where the primary's reads go: with no primary named, to the first node.
  const primaryOrFirst = (): string => namedPrimary() ?? nodes[0].id;
  let telemetry = false;
  let messageLogOn = false;
  let actions: ObjectValue = {};
  let available: Action[] = [];
  let bootstrapPending = false;

  /** The lists read, each with the primary known when it was asked for; undefined where the primary has no part in it. */
  const picks = new Map<string, { values: string[]; primary?: string | null }>();
  const jobs = new Map<string, Job>();
  const jobListeners = new Set<() => void>();
  const notifyJobs = () => {
    for (const listener of jobListeners) listener();
  };
  const resolveActionLabel = (actionId: string): string =>
    humanActionLabel(actionId, available.find(item => item.id === actionId)?.label);

  // One node's operations, a page of 200 at a time; a list past the cap fails rather than passing as complete.
  const listOperations = async (node: string): Promise<ObjectValue[]> => {
    const items: ObjectValue[] = [];
    let pageToken: string | undefined;
    for (let page = 0; page < 5; page += 1) {
      const body = successful(await call({ type: "admin/v1/operations", node, ...(pageToken && { pageToken }) }));
      if (!Array.isArray(body.items)) throw new Error(en.failed);
      items.push(...body.items.map(item => {
        const operation = object(item);
        return { ...operation, state: operation.state === "succeeded" ? "done" : operation.state };
      }));
      if (typeof body.nextPageToken !== "string") return items;
      pageToken = body.nextPageToken;
    }
    throw new Error(en.failed);
  };
  // The lines past the ones already held, a page of 200 at a time (`after` is the last line's number).
  // A very long log stops at the cap and the next read goes on from there.
  const readLog = async (node: string, id: string): Promise<string[]> => {
    let lines = jobs.get(id)?.log ?? [];
    for (let page = 0; page < 50; page += 1) {
      const body = successful(await call({ type: "admin/v1/operationLog", node, job: id, ...(lines.length && { after: String(lines.length) }) }));
      if (!Array.isArray(body.items)) throw new Error(en.failed);
      lines = [...lines, ...body.items.map(item => String(object(item).text ?? ""))];
      if (typeof body.nextPageToken !== "string") break;
    }
    return lines;
  };
  // What the page knows of a job may be newer than an answer that arrives: the page started or cancelled it,
  // or read it, after that answer was asked for. Every question and every such event takes the next number.
  let moment = 0;
  const knownAt = new Map<string, number>();
  // Jobs shown as cancelling because this page asked for it, before any node said so.
  const cancelGuesses = new Set<string>();
  // When a cancelling was learnt; `knownAt` holds when the question that brought it was asked.
  const cancellingHeard = new Map<string, number>();
  const know = (job: Job, at = ++moment) => {
    jobs.set(job.id, job);
    cancelGuesses.delete(job.id);
    if (job.state === "cancelling") cancellingHeard.set(job.id, ++moment);
    // An end counts from when it is learnt: a question still on its way may bring an earlier state.
    knownAt.set(job.id, Math.max(isJobActive(job.state) ? at : ++moment, knownAt.get(job.id) ?? 0));
  };
  const newerThan = (id: string, asked: number) => (knownAt.get(id) ?? 0) > asked;
  const cancelsUnanswered = new Set<string>();
  // A stale answer cannot change a cancelling state or make an ended job run again.
  const outdated = (answer: Job, asked: number) => {
    const held = jobs.get(answer.id);
    // Until the node answers the cancel, a job it still lists as waiting or running is being cancelled.
    const uncancelled = answer.state === "queued" || answer.state === "running";
    if (cancelsUnanswered.has(answer.id) && uncancelled) return true;
    // Nor does an answer on its way since before the cancelling was learnt know of it, but it may bring the end.
    if (held?.state === "cancelling" && uncancelled && (cancellingHeard.get(answer.id) ?? 0) > asked) return true;
    if (!held || !newerThan(held.id, asked)) return false;
    if (held.state === "cancelling") return answer.state !== "cancelling";
    return isJobActive(answer.state) && !isJobActive(held.state);
  };
  // `asked`: the number taken when the list was asked for.
  const ingestJobs = (rawList: unknown, scopedNode: string, asked: number) => {
    if (!Array.isArray(rawList)) return;
    const seen = new Set<string>();
    for (const item of rawList) {
      const parsed = parseJobRecord(item, resolveActionLabel, (item && typeof item === "object" && typeof (item as ObjectValue).id === "string") ? jobs.get(String((item as ObjectValue).id)) : undefined);
      if (!parsed) continue;
      seen.add(parsed.id);
      if (!outdated(parsed, asked)) know(parsed, asked);
    }
    for (const [id, existing] of jobs) {
      if (existing.node !== scopedNode) continue;
      if (!seen.has(id) && existing.state !== "cancelling" && !newerThan(id, asked)) {
        jobs.delete(id);
        knownAt.delete(id);
        cancellingHeard.delete(id);
      }
    }
    notifyJobs();
  };

  let idleLock: IdleLockState = { locked: false, busy: false, error: "" };
  const idleListeners = new Set<() => void>();
  interface LockedWaiter {
    key: string | null;
    message: AdminMessage;
    /** The primary the message was made for: it is sent to no other. Null: none was known, which must still be so.
     * Undefined: the primary has no part in it. */
    primary?: string | null;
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

  const primaryListeners = new Set<() => void>();
  // Every change of the inventory passes here, so nothing kept outlives the primary it was read for.
  const setInventory = (next: ObjectValue, nextNodes: NodeInfo[]): void => {
    const before = namedPrimary();
    inventory = next;
    nodes = nextNodes;
    const named = namedPrimary();
    if (named === before) return;
    for (const [key, { primary }] of picks) if (primary !== undefined && primary !== named) picks.delete(key);
    for (const listener of primaryListeners) listener();
  };
  // The nodes reads by number: an older answer changes nothing once a newer one, or its failure, was taken.
  let inventoryAsked = 0;
  let inventoryTaken = 0;
  // A read that failed or named no nodes: which node is the primary is not known until one succeeds. The nodes stay
  // on the page, and what concerns one of them alone still works.
  const loseInventory = (): void => setInventory({}, nodes);
  const takeInventory = (next: ObjectValue): void => {
    const nextNodes = nodesFrom(next);
    if (nextNodes.length === 0) throw new Error(en.failed);
    setInventory(next, nextNodes);
    telemetry = next.telemetry === true;
    messageLogOn = next.messageLog === true;
    for (const node of nextNodes) {
      const seeded = capabilityFromNode(node);
      if (seeded) nodeSources.set(node.id, seeded);
    }
  };
  // The nodes read: the inventory at connect, and Ask's mode at connect, at unlock and before a card sends.
  const nodesRead = (): AdminMessage => ({ type: "admin/nodes" });
  const loadBootstrap = async (): Promise<"ok" | "locked"> => {
    const inventoryRead = ++inventoryAsked;
    const [nodesReply, catalogueReply] = await Promise.all([
      send(nodesRead()),
      send({ type: "admin/catalogue" }),
    ]);
    if (nodesReply.status === 423 || catalogueReply.status === 423) {
      return "locked";
    }
    const nextInventory = successful(nodesReply);
    const nextCatalogue = successful(catalogueReply);
    takeInventory(nextInventory);
    inventoryTaken = inventoryRead;
    setAskMode(nextInventory.askMode === "acting" ? "acting" : "advisor");
    actions = object(nextCatalogue.actions);
    available = [...presentedActions(), ...tagActions, fleetRunAction, ...(accounts ? [adminKeyMintAction] : [])].filter(
      action => Object.hasOwn(actions, action.id) && object(actions[action.id]).risk === action.risk
        && (SERVER_RUNS_POWER || !powerIds.has(action.id)),
    );
    available.push(...catalogueForms(actions, available, () => nodes));
    available = available.map(action => ({ ...action, accepts: Object.keys(object(actions[action.id]).inputs ?? {}) }));
    // A locked box answers 423 to any Admin read: one list of the primary's operations tells at load.
    const hasOperations =
      nextCatalogue.messages !== null &&
      typeof nextCatalogue.messages === "object" &&
      !Array.isArray(nextCatalogue.messages) &&
      Object.hasOwn(nextCatalogue.messages, "admin/v1/operations");
    const asked = ++moment;
    const operationsNode = primaryOrFirst();
    if (hasOperations) await send({ type: "admin/v1/operations", node: operationsNode })
      .then(reply => {
        if (reply.status === 423) {
          setIdle({ locked: true, busy: false, error: "" });
          return;
        }
        if (reply.status >= 200 && reply.status < 300 && reply.body !== null && typeof reply.body === "object" && Array.isArray((reply.body as ObjectValue).items)) {
          ingestJobs(((reply.body as ObjectValue).items as unknown[]).map(item => {
            const operation = object(item);
            return { ...operation, state: operation.state === "succeeded" ? "done" : operation.state };
          }), operationsNode, asked);
        }
      })
      .catch(() => {});
    return "ok";
  };

  const initialBoot = await loadBootstrap();
  if (initialBoot === "locked") {
    bootstrapPending = true;
    idleLock = { locked: true, busy: false, error: "", bootstrap: true };
  }

  const parkLocked = (message: AdminMessage, primary?: string | null): Promise<Answer> => {
    const key = coalesceLockKey(message);
    if (key !== null) {
      const existing = lockedWaiters.find(item => item.key === key && item.primary === primary);
      if (existing?.promise) return existing.promise;
    }
    let resolveFn!: (answer: Answer) => void;
    let rejectFn!: (error: Error) => void;
    const waiter: LockedWaiter = {
      key,
      message,
      primary,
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

  // `primary` is the one the message was made for (LockedWaiter): each send and each replay after a lock comes through
  // here and is refused, unsent, unless the inventory held now still names it.
  const call = async (message: AdminMessage, primary?: string | null): Promise<Answer> => {
    heldPrimary(primary);
    if (idleLock.locked && message.type !== "admin/v1/unlock") {
      return parkLocked(message, primary);
    }
    const reply = await send(message);
    if (reply.status !== 423 || message.type === "admin/v1/unlock") return reply;
    setIdle({ locked: true, busy: false, error: "", ...(bootstrapPending ? { bootstrap: true } : {}) });
    return parkLocked(message, primary);
  };
  // The node's answer sets the mode (a 2xx without `acting` is an advisor); no answer leaves it as it was.
  // The same answer is the newer inventory: the primary may have moved, or a node left, since connect.
  const readAskMode = async (via: (message: AdminMessage) => Promise<Answer>): Promise<AskMode | "unknown"> => {
    const asked = ++inventoryAsked;
    const settle = (take: () => void): void => {
      if (asked < inventoryTaken) return;
      inventoryTaken = asked;
      take();
    };
    try {
      const reply = await via(nodesRead());
      if (reply.status < 200 || reply.status >= 300) {
        settle(loseInventory);
        return "unknown";
      }
      settle(() => { try { takeInventory(object(reply.body)); } catch { loseInventory(); } });
      setAskMode(object(reply.body).askMode === "acting" ? "acting" : "advisor");
      return askMode;
    } catch {
      settle(loseInventory);
      return "unknown";
    }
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
  // Accounts and groups live on the primary, and v1 takes them only there.
  const home = (name: string, node: string) => /^node\.(user|group)\./.test(name) ? primaryOrFirst() : node;
  // A request that names no primary is made here and now, for the one known at the call and not after the next await.
  const madeNow = (request: Request): Request => ({ ...request, primary: request.primary ?? namedPrimary() ?? "" });
  // Decided once, where the whole request is known: the primary it was made for, or undefined when it concerns one node
  // alone. Refuses, unsent, what needs the primary while none is known. A reviewed Ask request was resolved by the primary.
  const primaryFor = ({ action, node, inputs, ask, primary }: Request): string | undefined => {
    if (ask || !fleetWide(action, node, inputs)) return undefined;
    const named = requirePrimary();
    if (primary !== undefined) heldPrimary(primary);
    if (onlyPrimary(action) && node !== named) throw new Error(en.failed);
    return named;
  };
  const declaredInputsOf = (action: string): Record<string, string | string[]> => {
    const out: Record<string, string | string[]> = {};
    const uiEntry = available.find(entry => entry.id === action);
    if (uiEntry) {
      for (const [field, spec] of Object.entries(uiEntry.inputs)) out[field] = spec.kind;
    }
    const catEntry = Object.hasOwn(actions, action) && actions[action] && typeof actions[action] === "object" ? (actions[action] as ObjectValue).inputs : null;
    if (catEntry && typeof catEntry === "object" && !Array.isArray(catEntry)) {
      for (const [field, kind] of Object.entries(catEntry as ObjectValue)) {
        if (typeof kind === "string" || (Array.isArray(kind) && kind.every(item => typeof item === "string"))) {
          out[field] = kind as string | string[];
        }
      }
    }
    return out;
  };
  const submit = async (asked: Request, stepUp?: string) => {
    const request = madeNow(asked);
    const { action, node, inputs, ask, nodeName } = request;
    known(node);
    if (!Object.hasOwn(actions, action)) throw new Error(en.failed);
    // A reviewed Ask request is sent exactly as it was reviewed: its node and its canonical inputs.
    const encoded = await encodeInputs(ask ? inputs : withBools(action, inputs), declaredInputsOf(action));
    const primary = primaryFor(request);
    if (action.startsWith("chat.group.") && node !== namedPrimary()) throw new Error(en.failed);
    return call({
      type: "admin/run",
      action,
      node: ask ? node : home(action, node),
      inputs: ask ? canonicalizeActionInputs(action, encoded) : encoded,
      nonce: ask?.idempotencyKey ?? nonce(),
      ...(stepUp && { stepUp }),
      ...(!ask && nodeName !== undefined && { nodeName }),
      ...(ask && { ask: ask.ticket }),
      ...(ask?.confirm !== undefined && { confirm: ask.confirm }),
      ...(ask?.confirmTarget !== undefined && { confirmTarget: ask.confirmTarget }),
    }, primary);
  };
  const read = async (node: string, action: string, inputs: Record<string, string | number | boolean>) => {
    if (!Object.hasOwn(actions, action) || object(actions[action]).risk !== "read") throw new Error(en.failed);
    try {
      const body = successful(await submit({ node, action, inputs }));
      if (body.ok !== true) {
        if (Array.isArray(body.items)) {
          return { ...body, events: body.items };
        }
        throw new Error(en.failed);
      }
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

  // A cancel that did not go through undoes only its own "cancelling": a state read meanwhile stays.
  const keepRefusal = (id: string, current: Job, priorState: JobState, reason: string): void => {
    const latest = jobs.get(id) ?? current;
    const state = cancelGuesses.delete(id) ? priorState : latest.state;
    jobs.set(id, { ...latest, state, cancelError: reason });
  };

  const cancelJob = async (id: string): Promise<void> => {
    const current = jobs.get(id);
    if (!current) throw new Error(en.failed);
    const priorState: JobState = cancelGuesses.has(id) ? "running" : current.state;
    know({ ...current, state: "cancelling", cancelError: undefined });
    cancelGuesses.add(id);
    notifyJobs();
    let reply: Answer;
    cancelsUnanswered.add(id);
    try {
      reply = await call({ type: "admin/v1/cancel", node: current.node, job: id, nonce: nonce() });
    } catch (err) {
      const reason = err instanceof Error && err.message ? err.message : jobsText.cancelFailed;
      keepRefusal(id, current, priorState, reason);
      notifyJobs();
      throw new Error(reason);
    } finally {
      cancelsUnanswered.delete(id);
    }
    const isOk =
      reply.status >= 200 &&
      reply.status < 300 &&
      reply.body !== null &&
      typeof reply.body === "object" &&
      !Array.isArray(reply.body) &&
      typeof (reply.body as ObjectValue).state === "string";
    if (!isOk) {
      const reason = errorMessage(reply.body, jobsText.cancelFailed);
      keepRefusal(id, current, priorState, reason);
      notifyJobs();
      throw new Error(reason);
    }
    const latest = jobs.get(id) ?? current;
    const nextStateRaw = (reply.body as ObjectValue).state;
    const nextState: JobState =
      nextStateRaw === "queued" || nextStateRaw === "running" || nextStateRaw === "cancelling"
        ? "cancelling"
        : nextStateRaw === "succeeded" ? "done"
        : nextStateRaw === "failed" ||
            nextStateRaw === "interrupted" ||
            nextStateRaw === "cancelled"
          ? nextStateRaw
          : "cancelled";
    know({ ...latest, state: nextState, cancelError: undefined });
    notifyJobs();
  };

  // One object for the connection (the panel reads the queue again for a new one); it asks for the primary at each call.
  const pairing = accounts ? pairingApi(send, requirePrimary) : undefined;

  return {
    get nodes() {
      return nodes;
    },
    get primary() {
      return primaryOrFirst();
    },
    // Not said behind the lock: the node has not been asked yet.
    get primaryUnknown() {
      return !bootstrapPending && namedPrimary() === null;
    },
    get pairing() {
      return namedPrimary() === null ? undefined : pairing;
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
    catalogue: node => available.filter(action => (namedPrimary() !== null || !FLEET_WIDE_RE.test(action.id)) && (action.id !== ADMIN_KEY_MINT || node === namedPrimary()) && (!onlyPrimary(action.id) || node === namedPrimary())
      && (!["node.drain", "node.undrain"].includes(action.id) || !object(actions[action.id]).planned)
      && (action.id !== "placement.set" || Object.hasOwn(actions, "placement.show")) && allowsDeveloperAction(action.id, nodeSources.get(node) ?? null)),
    adminKeyGrants: scope => Object.entries<AdminRoute>(ADMIN_ROUTES).filter(([id, route]) => {
      if (route.binding !== "catalogue" || !route.scope || !Object.hasOwn(actions, id)) return false;
      const policy = object(actions[id]);
      return policy.noKey !== true && policy.root === "none" && policy.inherit === undefined &&
        (!route.destructive || scope === "admin") &&
        ADMIN_KEY_SCOPES.indexOf(route.scope) <= ADMIN_KEY_SCOPES.indexOf(scope);
    }).map(([id]) => id).sort(),
    picks: (node, list) => picks.get(JSON.stringify([node, list]))?.values ?? [],
    async fetchPicks(node, list) {
      known(node);
      // The list of nodes can be read without a primary, but one read under another primary is not kept.
      const primary = primaryList(list) ? requirePrimary() : list === "node.list" ? namedPrimary() : undefined;
      // These picks come from the selected node's backup reads. backup.list is a
      // picker identifier, and the node returns its inventory in backup.status.
      const values = list === "backup.destinations"
        ? parseNames({ summary: "", fields: object(await read(node, list, { node })) })
        : list === "backup.list"
          ? parseStatus({ summary: "", fields: object(await read(node, "backup.status", {})) })?.backups?.map(backup => backup.file) ?? []
          : successful(await call({ type: "admin/pick", node: home(list, node), list }, primary)).items;
      if (!Array.isArray(values) || !values.every(value => typeof value === "string")) throw new Error(en.failed);
      heldPrimary(primary);
      picks.set(JSON.stringify([node, list]), { values, ...(primary !== undefined && { primary }) });
      return values;
    },
    async stepUp(asked, proof) {
      const request = madeNow(asked);
      const { node, action, inputs, ask } = request;
      known(node);
      if (!accounts) return proof;
      // Browsers expose crypto.subtle only on https and loopback; refuse visibly rather than throw a TypeError.
      if (!globalThis.crypto?.subtle) throw new InsecureOriginError();
      const rawEncoded = await encodeInputs(ask ? inputs : withBools(action, inputs), declaredInputsOf(action));
      const normalized = ask ? canonicalizeActionInputs(action, rawEncoded) : rawEncoded;
      const encoded = new TextEncoder().encode(JSON.stringify(normalized));
      const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", encoded));
      const inputsHash = Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("");
      const primary = primaryFor(request);
      const { token } = successful(await call({
        type: "admin/stepUp", node: ask ? node : home(action, node), action, inputsHash, password: proof,
        // The review it confirms, so the node audits the step-up as the box's request.
        ...(ask && { ask: ask.ticket }),
      }, primary));
      if (typeof token !== "string") throw new Error(en.failed);
      return token;
    },
    async run(request, token): Promise<Result | StepUpRequired> {
      const reply = await submit(request, token);
      if (reply.status === 428) {
        const bodyObj = object(reply.body);
        const errCode = bodyObj.error && typeof bodyObj.error === "object" && !Array.isArray(bodyObj.error)
          ? (bodyObj.error as ObjectValue).code
          : undefined;
        if (bodyObj.stepUp === "required" && (bodyObj.risk === "risky" || bodyObj.risk === "danger")) {
          return { stepUp: "required", risk: bodyObj.risk };
        }
        if (errCode === "step_up_required") {
          const catRisk = object(actions[request.action]).risk;
          return { stepUp: "required", risk: catRisk === "risky" ? "risky" : "danger" };
        }
      }
      if (request.ask && reply.status >= 400) {
        // The primary refused the box's review (stale, used, mismatched, mistyped, busy, rate): nothing ran, and a caller never treats it as succeeded.
        const bodyObj = object(reply.body);
        const errObj = bodyObj.error && typeof bodyObj.error === "object" && !Array.isArray(bodyObj.error)
          ? (bodyObj.error as ObjectValue)
          : undefined;
        const refused = typeof bodyObj.refused === "string"
          ? bodyObj.refused
          : typeof errObj?.code === "string"
            ? errObj.code
            : undefined;
        const message = typeof bodyObj.error === "string"
          ? bodyObj.error
          : typeof errObj?.message === "string"
            ? errObj.message
            : en.failed;
        if (typeof refused === "string" && refused.startsWith("ask_")) {
          throw Object.assign(new Error(message || en.failed), { refused });
        }
      }
      if (unconfirmed(reply.body)) throw new AdminRunOutcomeUnknown();
      if (isSidecarsActionId(request.action) && reply.status === 503 && request.action === "desktop.install") {
        return {
          ok: false,
          refused: "root_unavailable",
          summary: en.desktopRootUnavailable,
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
      if (body.ok !== true) {
        if (typeof body.id === "string" && JOB_ID_RE.test(body.id) && typeof body.state === "string" && Array.isArray(body.children)) {
          const label = request.action;
          know({ id: body.id, node: request.node, label, state: "running", log: [] });
          return { job: body.id, summary: en.started };
        }
        if (typeof body.summary === "string" && typeof body.changed === "boolean") {
          const once = onceValues(request, body.once);
          return {
            summary: body.summary,
            ...(once && Object.keys(once).length ? { once } : {}),
          };
        }
        throw new Error(en.failed);
      }
      if (typeof body.job === "string") {
        const label = resolveActionLabel(request.action);
        const existing = jobs.get(body.job);
        know({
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
      const once = onceValues(request, result.once);
      return {
        summary: typeof result.summary === "string" ? result.summary : "",
        ...((object(actions[request.action]).risk === "read" || request.action === "placement.set") && result.fields != null ? { fields: object(result.fields) } : {}),
        ...(once && Object.keys(once).length ? { once } : {}),
      };
    },
    read,
    async runningJobs(node) {
      known(node);
      const running: { id: string; node: string; state: "running"; label: string; log: string[] }[] = [];
      let pageToken: string | undefined;
      // The route filters one exact state and queued or cancelling work is running work too, so read them all
      // and drop the finished ones. They come a page at a time; one page more than the cap is not "none".
      for (let page = 0; page < 5; page += 1) {
        const body = successful(await send({ type: "admin/v1/operations", node, ...(pageToken && { pageToken }) }));
        if (!Array.isArray(body.items)) throw Error(en.failed);
        for (const value of body.items) {
          const job = object(value);
          if (job.node !== node || typeof job.id !== "string") throw Error(en.failed);
          if (job.state === "succeeded" || job.state === "failed" || job.state === "cancelled" || job.state === "interrupted") continue;
          running.push({ id: job.id, node, state: "running", label: String(job.action ?? ""), log: [] });
        }
        if (typeof body.nextPageToken !== "string") return running;
        pageToken = body.nextPageToken;
      }
      throw Error(en.failed);
    },
    messageLogOn: () => messageLogOn,
    messageLog: async (after, limit) => successful(await call(messageLogRequest(primaryOrFirst(), after, limit), namedPrimary())),
    telemetry: () => telemetry,
    traces: async days => successful(await call({ type: "admin/v1/traces", node: primaryOrFirst(), days }, namedPrimary())),
    trace: async id => successful(await call({ type: "admin/v1/trace", node: primaryOrFirst(), trace: id }, namedPrimary())),
    jobs: node => [...jobs.values()].filter(job => job.node === node),
    watchJobs(listener) {
      jobListeners.add(listener);
      return () => { jobListeners.delete(listener); };
    },
    async refreshJobs(targetNode) {
      if (targetNode !== undefined) known(targetNode);
      // A node that cannot be read fails the refresh, but never hides the jobs of the nodes that answered.
      let failure: unknown;
      for (const node of targetNode !== undefined ? [targetNode] : nodes.map(item => item.id)) {
        try {
          const asked = ++moment;
          ingestJobs(await listOperations(node), node, asked);
        } catch (error) {
          failure ??= error;
        }
      }
      if (failure !== undefined) throw failure;
      return targetNode !== undefined
        ? [...jobs.values()].filter(job => job.node === targetNode)
        : [...jobs.values()];
    },
    async readJob(id) {
      if (!JOB_ID_RE.test(id)) return jobs.get(id) ?? null;
      // v1 reads an operation under its node: the job's own when this page knows it, else the primary's.
      const node = jobs.get(id)?.node ?? primaryOrFirst();
      const asked = ++moment;
      const body = successful(await call({ type: "admin/v1/operation", node, job: id }));
      // A log that cannot be read (an older box) leaves the lines already shown; the record still counts.
      const log = await readLog(node, id).catch(() => undefined);
      const parsed = parseJobRecord({ ...body, state: body.state === "succeeded" ? "done" : body.state, ...(log && { log }) }, resolveActionLabel, jobs.get(id));
      const held = jobs.get(id);
      if (!parsed) return held ?? null;
      // The log is read after the state, so its lines count also when the state is outdated.
      const stale = held && outdated(parsed, asked);
      const read = stale ? { ...held, log: parsed.log } : parsed;
      const job: Job = log && !isJobActive(read.state) ? { ...read, wholeLog: true } : read;
      // An outdated answer says nothing new of the state, so it must not hold back one asked for before it.
      if (stale) jobs.set(job.id, job);
      else know(job, asked);
      notifyJobs();
      return job;
    },
    cancelJob,
    cancel(id) {
      if (!jobs.has(id)) return;
      void cancelJob(id).catch(() => {});
    },
    askMode: () => askMode,
    watchAskMode(listener) {
      askModeListeners.add(listener);
      return () => { askModeListeners.delete(listener); };
    },
    refreshAskMode: () => readAskMode(call),
    idleLock: () => idleLock,
    watchIdleLock(listener) {
      idleListeners.add(listener);
      return () => { idleListeners.delete(listener); };
    },
    watchPrimary(listener) {
      primaryListeners.add(listener);
      return () => { primaryListeners.delete(listener); };
    },
    async unlock(password) {
      if (!password) {
        setIdle({ locked: true, busy: false, error: en.idleUnlockFailed, ...(bootstrapPending ? { bootstrap: true } : {}) });
        return false;
      }
      setIdle({ locked: true, busy: true, error: "", ...(bootstrapPending ? { bootstrap: true } : {}) });
      let reply: Answer;
      try {
        reply = await send({ type: "admin/v1/unlock", password });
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
      const bootstrapped = bootstrapPending;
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
      // The lock may have hidden a restart: the node's mode is read again before anything kept is sent, as at
      // connect. An Ask message kept from before goes out only on `acting`; an advisor (or an unread mode) drops
      // it unsent, and the box drops its cards on the advisor reading.
      const mode = bootstrapped ? askMode : await readAskMode(send);
      setIdle({ locked: false, busy: false, error: "" });
      const pending = lockedWaiters.splice(0, lockedWaiters.length);
      for (const item of pending) {
        if (isAskActing(item.message) && mode !== "acting") {
          item.reject(mode === "unknown" ? new AskModeUnknownError() : new AskAdvisorError());
          continue;
        }
        // One for a node that is gone is not sent either.
        const { node } = item.message;
        if (typeof node === "string" && !nodes.some(held => held.id === node)) {
          item.reject(new Error(namedPrimary() === null && item.primary !== undefined ? en.primaryUnknown : en.failed));
          continue;
        }
        void call(item.message, item.primary).then(item.resolve, item.reject);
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
    async moveJob(node, id) {
      if (node !== namedPrimary() || !JOB_ID_RE.test(id)) throw Error(en.failed);
      // v1's operation read: a job the caller may not see answers 404, which ends in the same refusal.
      return readMoveJob(successful(await send({ type: "admin/v1/operation", node, job: id })), node, id);
    },
    async jobStatus(id: string): Promise<BundleJobStatus | null> {
      if (!JOB_ID_RE.test(id)) throw new Error(en.failed);
      const body = successful(await call({ type: "admin/job", job: id }));
      return parseBundleJobStatus(body.job);
    },
    async operationStatus(node: string, id: string): Promise<AdminOperationStatus | null> {
      known(node);
      if (!JOB_ID_RE.test(id)) throw new Error(en.failed);
      const reply = await send({ type: "admin/v1/operation", node, job: id });
      if (reply.status === 502 || reply.status === 503) {
        return { id, node, state: "unknown" };
      }
      const body = successful(reply);
      return parseOperationStatus(body.job ?? body);
    },
    async authority(): Promise<Authority> {
      if (inBrowser) return webAuthority();
      const body = successful(await send({ type: "admin/public/authority" }));
      if (body.ok !== true || (body.pem !== null && typeof body.pem !== "string")) throw new Error(en.failed);
      return { pem: body.pem, web: reported(body.web), ...named(body.authority) };
    },
    async downloadBundle(node: string, jobId: string): Promise<DownloadedBundle> {
      known(node);
      if (!JOB_ID_RE.test(jobId)) throw new Error(en.failed);
      // The page's own send, not the wrapper above: the browser downloads over its own route.
      if (inBrowser) {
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
    // The type comes last: an input can never rename the message.
    askAnswer: (operation, inputs) => send({ ...inputs, type: `admin/v1/${operation}` }),
    async askReview({ node, action, inputs, words, review, undo }: AskReviewRequest): Promise<AskReview | AskRefusal> {
      known(node);
      if (!Object.hasOwn(actions, action)) throw new Error(en.failed);
      const reply = await send({
        type: "admin/v1/askReview", node, action, inputs: await encodeInputs(inputs, declaredInputsOf(action)), words,
        ...(review !== undefined && { review }), ...(undo !== undefined && { undo }),
      });
      if (reply.status === 200) return askReviewFrom(object(reply.body));
      const body = object(reply.body);
      if (typeof body.refused !== "string") throw new Error(en.failed);
      const errDetail = body.error && typeof body.error === "object" && !Array.isArray(body.error)
        ? (body.error as ObjectValue)
        : null;
      return {
        refused: body.refused,
        error: typeof body.error === "string"
          ? body.error
          : typeof errDetail?.message === "string"
            ? errDetail.message
            : en.failed,
        ...(typeof body.retryAfter === "number" && { retryAfter: body.retryAfter }),
        ...(Array.isArray(body.pageInputs) && { pageInputs: pageInputsFrom(body.pageInputs) }),
        ...(body.clearDraft === true && { clearDraft: true }),
      };
    },
    async askCancel(which: AskCancelTarget): Promise<AskCancelResult> {
      const named = typeof which === "string" ? { ticket: which } : {
        review: which.review,
        ...(which.ticket !== undefined && { ticket: which.ticket }),
        ...(which.intent === true && { intent: true }),
      };
      const body = successful(await send({ type: "admin/v1/askCancel", ...named }));
      const cancelled = body.cancelled === true;
      const state: AskCancelState =
        body.state === "cancelled" || body.state === "used" || body.state === "running" || body.state === "unknown"
          ? body.state
          : cancelled
            ? "cancelled"
            : "unknown";
      let receipt: AskCancelReceipt | undefined;
      if (body.receipt && typeof body.receipt === "object" && !Array.isArray(body.receipt)) {
        const raw = body.receipt as ObjectValue;
        const rState = raw.state;
        if (
          typeof raw.idempotencyKey === "string" &&
          raw.idempotencyKey.length > 0 &&
          (rState === "running" || rState === "succeeded" || rState === "job" || rState === "failed")
        ) {
          receipt = {
            idempotencyKey: raw.idempotencyKey,
            ...(typeof raw.receiptId === "string" && raw.receiptId.length > 0 ? { receiptId: raw.receiptId } : {}),
            state: rState,
            ...(typeof raw.summary === "string" && raw.summary.length > 0 ? { summary: raw.summary } : {}),
            ...(typeof raw.job === "string" && raw.job.length > 0 ? { job: raw.job } : {}),
          };
        }
      }
      return { cancelled, state, ...(receipt ? { receipt } : {}) };
    },
  };
}

function parseOperationStatus(raw: unknown): AdminOperationStatus | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const obj = raw as ObjectValue;
  if (typeof obj.id !== "string" || typeof obj.node !== "string") return null;
  if (obj.unknown === true) {
    return { id: obj.id, node: obj.node, state: "unknown" };
  }
  const rawState = obj.state;
  let state: AdminOperationState;
  switch (rawState) {
    case "queued":
    case "running":
    case "cancelling":
    case "cancelled":
    case "failed":
    case "interrupted":
      state = rawState;
      break;
    case "done":
    case "succeeded":
      state = "succeeded";
      break;
    default:
      state = "unknown";
      break;
  }
  const resObj = obj.result && typeof obj.result === "object" && !Array.isArray(obj.result)
    ? (obj.result as ObjectValue)
    : null;
  const errObj = obj.error && typeof obj.error === "object" && !Array.isArray(obj.error)
    ? (obj.error as ObjectValue)
    : null;
  const summary = typeof resObj?.summary === "string" && resObj.summary.trim().length > 0
    ? resObj.summary
    : undefined;
  const error = typeof obj.error === "string" && obj.error.trim().length > 0
    ? obj.error
    : typeof errObj?.message === "string" && errObj.message.trim().length > 0
      ? errObj.message
      : state === "failed" || state === "interrupted"
        ? summary
        : undefined;
  return {
    id: obj.id,
    node: obj.node,
    ...(typeof obj.action === "string" ? { action: obj.action } : {}),
    state,
    ...(summary !== undefined ? { summary } : {}),
    ...(error !== undefined ? { error } : {}),
  };
}

function pageInputsFrom(value: unknown): AskPageInput[] {
  if (!Array.isArray(value)) throw new Error(en.failed);
  return value.map(item => {
    const { field, required } = object(item);
    if (typeof field !== "string" || typeof required !== "boolean") throw new Error(en.failed);
    return { field, required };
  });
}

/** The primary's review, checked field by field: the page draws only what the primary resolved. */
function askReviewFrom(body: ObjectValue): AskReview {
  const text = (value: unknown) => { if (typeof value !== "string" || !value) throw new Error(en.failed); return value; };
  const flag = (value: unknown) => { if (typeof value !== "boolean") throw new Error(en.failed); return value; };
  const target = object(body.target);
  const scope = target.scope === "primary" ? "primary" : target.scope === "fleet" ? "fleet" : target.scope === "node" ? "node" : null;
  const risk = body.risk;
  if (!scope || (risk !== "read" && risk !== "change" && risk !== "risky" && risk !== "danger")) throw new Error(en.failed);
  let members: AskFleetMember[] | undefined;
  if (scope === "fleet" || target.members != null) {
    if (!Array.isArray(target.members) || (scope === "fleet" && target.members.length === 0)) throw new Error(en.failed);
    members = target.members.map(raw => {
      const entry = object(raw);
      return { id: text(entry.id), name: text(entry.name), revision: text(entry.revision) };
    });
  }
  const snapshot = typeof target.snapshot === "string" && target.snapshot.length > 0 ? target.snapshot : undefined;
  const confirm = body.confirm == null ? null : object(body.confirm);
  if (confirm && confirm.kind !== "object" && confirm.kind !== "node") throw new Error(en.failed);
  const undo = body.undo == null ? null : object(body.undo);
  return {
    ticket: text(body.ticket), action: text(body.action), node: text(body.node),
    target: { id: text(target.id), name: text(target.name), scope, ...(members && { members }), ...(snapshot && { snapshot }) },
    inputs: object(body.inputs), pageInputs: pageInputsFrom(body.pageInputs),
    risk, cuts: flag(body.cuts), long: flag(body.long), stepUp: flag(body.stepUp),
    stepUpKind: body.stepUpKind === "nodeName" ? "nodeName" : "password",
    confirm: confirm ? { kind: confirm.kind as "object" | "node", phrase: text(confirm.phrase) } : null,
    undo: undo ? { action: text(undo.action), inputs: object(undo.inputs) as Inputs } : null,
    expiresIn: typeof body.expiresIn === "number" ? body.expiresIn : 0,
  };
}
