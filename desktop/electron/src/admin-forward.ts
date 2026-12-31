// The desktop forwarder of Admin mode (ADMIN_UI §4.1, §4.4, §10.3; row A24).
//
// The page never opens a network connection: it sends `admin/*` messages through the one IPC channel,
// the main process checks each against the catalogue in `ragon-rs/web/policy.json` (`adminActions`,
// read through shared/policy.ts) and forwards it over HTTPS to the primary's `/api/admin/*` routes,
// under the node's pinned CA and with the signed-in token (aud `ragon-web`). The token and the
// pin stay here: the page gets the status and the JSON answer, never either. Another hop checks again.

import https from "node:https";

import adminRestFile from "../../../ragon-rs/web/admin-rest.json";
import policyFile from "../../../ragon-rs/web/policy.json";
import { AdminRefusal, vetAdminMessage } from "../../shared/policy";
import { sendOnV1, withLegacyConfirm } from "../../ui/src/admin/v1Send";
import { ADMIN_TEXT } from "./admin-text";
import { primarySocket } from "./primary-trust";

/** Where the primary is and what to present to it: its node id names the pinned CA that its certificate must chain to. */
export interface AdminTarget {
  url: string;
  nodeId: string;
  token: string;
}

export interface AdminRequest {
  method: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  url: string;
  /** The pinned CA (PEM) of the primary node: the trust root of this one request. */
  ca: string;
  /** The id of the primary whose authority `ca` is, which its certificate has to name; null where none is known. */
  node: string | null;
  /** `ca` was named by the person, not taken from the pin store. */
  operatorCa?: boolean;
  headers: Record<string, string>;
  body: string | null;
  maxBytes?: number;
}

export interface AdminReply {
  status: number;
  body: string;
  bodyBytes?: Uint8Array;
  headers?: Record<string, string>;
}

export type AdminTransport = (request: AdminRequest) => Promise<AdminReply>;

/** What the page receives: the primary's status (a 428 is the step-up question, not a failure) and its JSON. */
export interface AdminAnswer {
  status: number;
  body: unknown;
  /** The Retry-After header in whole seconds, on the Ask box's answers and reviews. */
  retryAfter?: number;
  /** An action was sent and no answer was read: it may have run. Its status is 0. */
  lost?: true;
}

/** A request that changes something was written, and what became of it was not read. */
export class AdminReplyLost extends Error {
  constructor(message: string, readonly code?: string) {
    super(message);
  }
}

type RestRouteEntry = {
  id: string;
  method: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  path: string;
  binding: string;
  targetField?: string;
  destructive?: boolean;
};

const CATALOGUE_V1_ROUTES: ReadonlyMap<string, RestRouteEntry> = new Map(
  (adminRestFile as RestRouteEntry[])
    .filter(entry => entry.binding === "catalogue")
    .map(entry => [entry.id, entry]),
);

const POLICY_ACTIONS = (policyFile.adminActions.actions as unknown as Record<
  string,
  { risk?: string; inputs?: Record<string, unknown>; inherit?: string | boolean; when?: { field: string; equals?: unknown; risk?: string }[] }
>);

function sortJson(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(sortJson);
  if (value !== null && typeof value === "object") {
    const out: Record<string, unknown> = {};
    for (const key of Object.keys(value as Record<string, unknown>).sort()) {
      out[key] = sortJson((value as Record<string, unknown>)[key]);
    }
    return out;
  }
  return value;
}

function canonicalInputs(action: string, inputs: Record<string, unknown>): Record<string, unknown> {
  const next: Record<string, unknown> = { ...inputs };
  const entry = Object.hasOwn(POLICY_ACTIONS, action) ? POLICY_ACTIONS[action] : undefined;
  if (entry?.inputs) {
    for (const [name, spec] of Object.entries(entry.inputs)) {
      if (spec === "bool" && !Object.hasOwn(next, name)) next[name] = false;
    }
  }
  if (typeof next.action === "string" && Object.hasOwn(POLICY_ACTIONS, next.action) && next.inputs && typeof next.inputs === "object" && !Array.isArray(next.inputs)) {
    next.inputs = canonicalInputs(next.action, next.inputs as Record<string, unknown>);
  }
  return sortJson(next) as Record<string, unknown>;
}

function isDestructiveAction(route: RestRouteEntry, action: string, inputs: Record<string, unknown>): boolean {
  if (route.destructive === true) return true;
  const entry = Object.hasOwn(POLICY_ACTIONS, action) ? POLICY_ACTIONS[action] : undefined;
  if (!entry) return false;
  if (entry.inherit && typeof inputs.action === "string" && inputs.inputs && typeof inputs.inputs === "object" && !Array.isArray(inputs.inputs)) {
    const innerRoute = CATALOGUE_V1_ROUTES.get(inputs.action);
    return innerRoute ? isDestructiveAction(innerRoute, inputs.action, inputs.inputs as Record<string, unknown>) : false;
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

/** The message type to the route on the primary: the method and the last path part. */
const ROUTES: Readonly<Record<string, { method: "GET" | "POST"; path: string }>> = {
  "admin/catalogue": { method: "GET", path: "catalogue" },
  "admin/nodes": { method: "GET", path: "nodes" },
  "admin/run": { method: "POST", path: "run" },
  "admin/stepUp": { method: "POST", path: "v1/session/step-ups" },
  "admin/v1/unlock": { method: "POST", path: "v1/session:unlock" },
  "admin/v1/askReview": { method: "POST", path: "v1/assistant/reviews" },
  "admin/v1/askCancel": { method: "POST", path: "v1/assistant/reviews:cancel" },
  "admin/v1/askAdmin": { method: "POST", path: "v1/assistant/answers" },
  "admin/v1/adminReference": { method: "GET", path: "v1/assistant/reference" },
  "admin/v1/operation": { method: "GET", path: "v1/operation" },
  "admin/v1/operations": { method: "GET", path: "v1/operations" },
  "admin/v1/operationLog": { method: "GET", path: "v1/operationLog" },
  "admin/v1/traces": { method: "GET", path: "v1/traces" },
  "admin/v1/trace": { method: "GET", path: "v1/trace" },
  "admin/v1/messageLog": { method: "GET", path: "v1/messageLog" },
  "admin/v1/cancel": { method: "POST", path: "v1/cancel" },
  // Built by `sendOnV1` with the node in the path; the paths here are never dialled.
  "admin/v1/pairingRequests": { method: "GET", path: "v1/pairing-requests" },
  "admin/v1/approvePairing": { method: "POST", path: "v1/pairing-requests" },
  "admin/jobs": { method: "GET", path: "jobs" },
  "admin/job": { method: "GET", path: "job" },
  "admin/cancel": { method: "POST", path: "cancel" },
  "admin/logTicket": { method: "POST", path: "logTicket" },
  "admin/audit": { method: "GET", path: "audit" },
  "admin/pick": { method: "GET", path: "pick" },
};

/** The old route of the primary for `path`, one place for what v1 has not replaced. */
const oldRoute = (path: string): string => `/api/admin/${path}`;

/** The Ask box's messages, whose answers pass Retry-After on. */
const ASK_MESSAGES: ReadonlySet<string> = new Set(["admin/v1/askAdmin", "admin/v1/adminReference", "admin/v1/askReview", "admin/v1/askCancel"]);

/** Retry-After as whole seconds; an HTTP date or anything else is left out (the box then waits its default). */
function retryAfterSeconds(header: string | undefined): number | undefined {
  return header !== undefined && /^\d{1,6}$/.test(header.trim()) ? Number(header.trim()) : undefined;
}

export const ADMIN_ORIGIN = "app://-";
export const ADMIN_REPLY_MAX = 4 * 1024 * 1024;
export const ADMIN_BUNDLE_MAX = 16 * 1024 * 1024;
export const ADMIN_TIMEOUT_MS = 30_000;

/** HTTPS to the primary: the certificate must pass {@link primarySocket}, checked before one byte is written. */
export const pinnedHttps: AdminTransport = (request) =>
  new Promise((resolve, reject) => {
    const url = new URL(request.url);
    if (url.protocol !== "https:") return reject(new Error(ADMIN_TEXT["admin.plainHttp"]));
    if (!request.ca) return reject(new Error(ADMIN_TEXT["admin.badPin"]));
    const host = url.hostname.replace(/^\[|\]$/g, "");
    let settled = false;
    const finish = (done: () => void): void => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      done();
    };
    // From the write on, a change that is not answered may have been made; a refusing status says it was not.
    let written = false;
    let status = 0;
    // `code` is what went wrong in a word, for the sign-in to show: never an address, a key or a token.
    const fail = (message: string, code?: string): void => finish(() => reject(written && request.method !== "GET" && status < 400
      ? new AdminReplyLost(message, code)
      : Object.assign(new Error(message), { code })));
    const { socket, proven } = primarySocket(url, request);
    const timer = setTimeout(() => {
      fail(ADMIN_TEXT["admin.unreachable"], "ETIMEDOUT");
      socket.destroy();
    }, ADMIN_TIMEOUT_MS);
    proven.then(() => {
      if (settled) return;
      const sent = https.request(
        {
          method: request.method,
          host,
          path: `${url.pathname}${url.search}`,
          // The Host header is the URL's authority (name and port), never the dialled address.
          headers: { ...request.headers, Host: url.host },
          createConnection: () => socket,
        },
        (response) => {
          status = response.statusCode ?? 0;
          const parts: Buffer[] = [];
          let size = 0;
          const replyCap = request.maxBytes ?? ADMIN_REPLY_MAX;
          response.on("data", (chunk: Buffer) => {
            size += chunk.length;
            if (size > replyCap) {
              socket.destroy();
              fail(ADMIN_TEXT["admin.tooLarge"]);
              return;
            }
            parts.push(chunk);
          });
          response.on("end", () => finish(() => {
            const combined = Buffer.concat(parts);
            const responseHeaders: Record<string, string> = {};
            for (const [key, val] of Object.entries(response.headers)) {
              if (typeof val === "string") responseHeaders[key.toLowerCase()] = val;
              else if (Array.isArray(val) && val.length > 0) responseHeaders[key.toLowerCase()] = val.join(", ");
            }
            resolve({
              status: response.statusCode ?? 0,
              body: combined.toString("utf8"),
              headers: responseHeaders,
              ...(request.maxBytes !== undefined ? { bodyBytes: new Uint8Array(combined) } : {}),
            });
          }));
          // A reset after the headers never ends the body: settle on every way it can stop.
          response.on("aborted", () => fail(ADMIN_TEXT["admin.unreachable"]));
          response.on("error", () => fail(ADMIN_TEXT["admin.unreachable"]));
          response.on("close", () => fail(ADMIN_TEXT["admin.unreachable"]));
        },
      );
      sent.once("error", (error: NodeJS.ErrnoException) => fail(ADMIN_TEXT["admin.unreachable"], error.code));
      written = true;
      sent.end(request.body ?? undefined);
    }).catch((error: NodeJS.ErrnoException) => fail(error.message, error.code));
  });

type Lists = Record<string, readonly string[]>;

export class AdminForwarder {
  private session: AdminTarget | null = null;
  private readonly lists = new Map<string, Lists>();
  private readonly snapshots = new Map<string, string>();

  constructor(
    private readonly target: () => Promise<AdminTarget | null>,
    private readonly transport: AdminTransport = pinnedHttps,
    private readonly caOf: (nodeId: string) => Promise<string | null> = async () => null,
  ) {}

  /**
   * Checks `message` against the catalogue, then forwards it. Refusals throw {@link AdminRefusal} before anything is sent.
   * The page cannot tell one thrown error from another, so an action whose answer was lost is an answer ({@link AdminAnswer.lost}).
   */
  async forward(message: unknown): Promise<AdminAnswer> {
    try {
      return await this.send(message);
    } catch (error) {
      const { type, ask } = (message ?? {}) as { type?: unknown; ask?: unknown };
      if (error instanceof AdminReplyLost && type === "admin/run" && !ask) return { status: 0, body: null, lost: true };
      throw error;
    }
  }

  private async send(message: unknown): Promise<AdminAnswer> {
    const target = await this.target();
    if (!this.sameSession(target)) {
      this.lists.clear();
      this.snapshots.clear();
      this.session = target;
    }
    if (
      typeof message === "object" &&
      message !== null &&
      !Array.isArray(message) &&
      (message as Record<string, unknown>).type === "admin/bundleDownload"
    ) {
      return this.forwardBundleDownload(message as Record<string, unknown>, target);
    }
    if (
      typeof message === "object" &&
      message !== null &&
      !Array.isArray(message) &&
      (message as Record<string, unknown>).type === "admin/public/authority"
    ) {
      return this.forwardAuthority(message as Record<string, unknown>, target);
    }
    let vetted;
    try {
      const node = typeof message === "object" && message !== null && "node" in message ? message.node : null;
      const lists = typeof node === "string" ? this.lists.get(node) : undefined;
      vetted = vetAdminMessage(message, lists);
    } catch (error) {
      if (error instanceof AdminRefusal) throw new AdminRefusal(`${ADMIN_TEXT["admin.refused"]} (${error.message})`);
      throw error;
    }
    const type = String(vetted.type);
    const route = ROUTES[type];
    if (!route) throw new AdminRefusal(ADMIN_TEXT["admin.refused"]);
    if (!target) throw new Error(ADMIN_TEXT["admin.notConnected"]);
    if (!/^https:\/\//i.test(target.url)) throw new Error(ADMIN_TEXT["admin.plainHttp"]);
    const ca = await this.caOf(target.nodeId);
    if (!ca) throw new Error(ADMIN_TEXT["admin.badPin"]);
    const { type: _type, ...fields } = vetted;
    const operationRead = (route.path === "v1/operation" || route.path === "job") && typeof fields.node === "string";
    const reviewedRun = route.path === "run" && (typeof fields.ask === "string" || fields.action === "audit.search");
    // What v1 serves for the page goes there, with the same rules as the web page. A primary
    // without v1 is not tried again on the old route: it has to be updated.
    const operationList = route.path === "v1/operations" && typeof fields.node === "string";
    const operationLog = route.path === "v1/operationLog" && typeof fields.node === "string" && typeof fields.job === "string";
    const traceRead = (route.path === "v1/traces" || route.path === "v1/trace") && typeof fields.node === "string";
    const messageLogRead = route.path === "v1/messageLog" && typeof fields.node === "string";
    const operationCancel = route.path === "v1/cancel" && typeof fields.node === "string" && typeof fields.job === "string" && typeof fields.nonce === "string";
    const onV1 = operationRead || operationList || operationLog || operationCancel || traceRead || messageLogRead || reviewedRun ? null : sendOnV1(type, fields, async (request) => {
      const answer = await this.exchange(target, ca, request.method, request.url, request.headers, request.body ?? null);
      // A primary also answers 404 to a caller it does not admit: it is an old one only if it has
      // no v1 session either and still serves the old route.
      const get = (path: string) => this.exchange(target, ca, "GET", path, {}, null);
      if (answer.status === 404 && (await get("/api/admin/v1/session")).status === 404
        && (await get(oldRoute("catalogue"))).status === 200) {
        throw new Error(ADMIN_TEXT["admin.updatePrimary"]);
      }
      return answer;
    });
    let answer: AdminAnswer;
    if (onV1) {
      answer = await onV1;
    } else {
      const base = new URL(target.url);
      base.search = "";
      base.hash = "";
      const headers: Record<string, string> = {};
      let method: AdminRequest["method"] = route.method;
      let body: string | null = null;

      if (operationRead) {
        method = "GET";
        base.pathname = `/api/admin/v1/nodes/${encodeURIComponent(String(fields.node))}/operations/${encodeURIComponent(String(fields.job))}`;
      } else if (operationList) {
        method = "GET";
        base.pathname = `/api/admin/v1/nodes/${encodeURIComponent(String(fields.node))}/operations`;
        base.search = new URLSearchParams({ pageSize: "200", ...(typeof fields.state === "string" && { state: fields.state }), ...(typeof fields.pageToken === "string" && { pageToken: fields.pageToken }) }).toString();
      } else if (operationLog) {
        method = "GET";
        base.pathname = `/api/admin/v1/nodes/${encodeURIComponent(String(fields.node))}/operations/${encodeURIComponent(String(fields.job))}/log`;
        base.search = new URLSearchParams({ pageSize: "200", ...(typeof fields.after === "string" && { after: fields.after }) }).toString();
      } else if (traceRead) {
        base.pathname = `/api/admin/v1/nodes/${encodeURIComponent(String(fields.node))}/traces${typeof fields.trace === "string" ? `/${encodeURIComponent(fields.trace)}` : ""}`;
        if (route.path === "v1/traces") base.search = new URLSearchParams({ days: String(fields.days) }).toString();
      } else if (messageLogRead) {
        base.pathname = `/api/admin/v1/nodes/${encodeURIComponent(String(fields.node))}/message-log`;
        base.search = new URLSearchParams(["after", "limit"].flatMap((name) => (typeof fields[name] === "number" ? [[name, String(fields[name])]] : []))).toString();
      } else if (operationCancel) {
        base.pathname = `/api/admin/v1/nodes/${encodeURIComponent(String(fields.node))}/operations/${encodeURIComponent(String(fields.job))}:cancel`;
        headers["Idempotency-Key"] = String(fields.nonce);
        body = "{}";
      } else if (reviewedRun) {
        const action = String(fields.action);
        const node = String(fields.node);
        const v1Route = CATALOGUE_V1_ROUTES.get(action);
        if (!v1Route) throw new AdminRefusal(ADMIN_TEXT["admin.refused"]);
        method = v1Route.method;
        base.pathname = `/api/admin/v1${v1Route.path.replace("{nodeId}", encodeURIComponent(node))}`;
        const rawInputs = fields.inputs && typeof fields.inputs === "object" && !Array.isArray(fields.inputs)
          ? (fields.inputs as Record<string, unknown>)
          : {};
        const inputs = canonicalInputs(action, rawInputs);
        if (typeof fields.ask === "string") {
          headers["Admin-Review"] = fields.ask;
        }
        if (method === "GET") {
          for (const name of Object.keys(inputs).sort()) {
            const value = inputs[name];
            if (value === undefined) continue;
            for (const item of Array.isArray(value) ? value : [value]) base.searchParams.append(name, String(item));
          }
        } else {
          headers["Idempotency-Key"] = String(fields.nonce);
          if (typeof fields.stepUp === "string") headers["Admin-Step-Up"] = fields.stepUp;
          const payload: Record<string, unknown> = { ...inputs };
          if (typeof fields.confirm === "string") payload.confirmPhrase = fields.confirm;
          const explicitTarget = typeof fields.confirmTarget === "string" && fields.confirmTarget.length > 0
            ? fields.confirmTarget
            : typeof fields.ask === "string"
              ? this.snapshots.get(fields.ask)
              : undefined;
          if (explicitTarget || isDestructiveAction(v1Route, action, inputs)) {
            const chosen = explicitTarget ?? (v1Route.targetField ? inputs[v1Route.targetField] : undefined);
            const confirmTarget = typeof chosen === "string" && chosen.length > 0 ? chosen : node;
            payload.confirm = { action, nodeId: node, target: confirmTarget };
          }
          body = JSON.stringify(payload);
        }
      } else {
        base.pathname = oldRoute(route.path);
        if (route.method === "GET") {
          for (const [name, value] of Object.entries(fields)) {
            if (value !== undefined && value !== null) base.searchParams.set(name, typeof value === "string" ? value : JSON.stringify(value));
          }
        } else {
          body = JSON.stringify(route.path === "run" ? withLegacyConfirm(fields) : fields);
        }
      }

      if (body !== null) headers["Content-Type"] = "application/json";
      answer = await this.exchange(target, ca, method, `${base.pathname}${base.search}`, headers, body);
    }
    if (type === "admin/v1/askReview" && answer.status === 200 && this.sameSession(target) && answer.body && typeof answer.body === "object" && !Array.isArray(answer.body)) {
      const rev = answer.body as Record<string, unknown>;
      const revTarget = rev.target && typeof rev.target === "object" && !Array.isArray(rev.target) ? (rev.target as Record<string, unknown>) : null;
      if (typeof rev.ticket === "string" && typeof revTarget?.snapshot === "string" && revTarget.snapshot.length > 0) {
        this.snapshots.set(rev.ticket, revTarget.snapshot);
      }
    }
    if (type === "admin/pick" && answer.status === 200 && this.sameSession(target)) {
      this.remember(String(fields.node), String(fields.list), answer.body);
    }
    // The Ask box's questions and reviews wait as the node says; no other page answer carries Retry-After.
    const { retryAfter, ...plain } = answer;
    return ASK_MESSAGES.has(type) && retryAfter !== undefined ? { ...plain, retryAfter } : plain;
  }

  /** One request to the primary, dropped if the signed-in session changes around it. */
  private async exchange(
    target: AdminTarget,
    ca: string,
    method: AdminRequest["method"],
    path: string,
    extra: Record<string, string>,
    body: string | null,
  ): Promise<AdminAnswer> {
    const headers: Record<string, string> = {
      ...extra, Authorization: `Bearer ${target.token}`, Origin: ADMIN_ORIGIN, Accept: "application/json",
    };
    if (body !== null) headers["Content-Length"] = String(Buffer.byteLength(body));
    if (!this.sameSession(await this.target(), target)) throw new Error(ADMIN_TEXT["admin.notConnected"]);
    const reply = await this.transport({ method, url: new URL(path, target.url).toString(), ca, node: target.nodeId, headers, body });
    // The request is out: an answer that cannot be used leaves a change unknown, unless it refused it.
    const unread = (message: string): Error => (method !== "GET" && reply.status < 400 ? new AdminReplyLost(message) : new Error(message));
    if (!this.sameSession(await this.target(), target)) throw unread(ADMIN_TEXT["admin.notConnected"]);
    let parsed: unknown = null;
    if (reply.body.length > 0) {
      try {
        parsed = JSON.parse(reply.body);
      } catch {
        // The node's 404 is plain text ("Not found."), and it says nothing a body would add.
        if (reply.status !== 404) throw unread(ADMIN_TEXT["admin.notJson"]);
      }
    }
    // Retry-After in whole seconds; forward() keeps it only on the Ask messages' answers.
    const retryAfter = retryAfterSeconds(reply.headers?.["retry-after"]);
    return { status: reply.status, body: parsed, ...(retryAfter !== undefined && { retryAfter }) };
  }

  private sameSession(target: AdminTarget | null, other = this.session): boolean {
    return target?.nodeId === other?.nodeId && target?.url === other?.url && target?.token === other?.token;
  }

  /** The primary's certificate authority, public at `/ragon/v1/ca.pem`: no token goes with it. */
  private async forwardAuthority(raw: Record<string, unknown>, target: AdminTarget | null): Promise<AdminAnswer> {
    if (Object.keys(raw).length !== 1) throw new AdminRefusal(ADMIN_TEXT["admin.refused"]);
    if (!target) throw new Error(ADMIN_TEXT["admin.notConnected"]);
    if (!/^https:\/\//i.test(target.url)) throw new Error(ADMIN_TEXT["admin.plainHttp"]);
    const ca = await this.caOf(target.nodeId);
    if (!ca) throw new Error(ADMIN_TEXT["admin.badPin"]);
    const url = new URL("/ragon/v1/ca.pem", target.url);
    const reply = await this.transport({ method: "GET", url: url.toString(), ca, node: target.nodeId, headers: {}, body: null });
    if (!this.sameSession(await this.target(), target)) throw new Error(ADMIN_TEXT["admin.notConnected"]);
    if (reply.status !== 200 && reply.status !== 404) return { status: reply.status, body: {} };
    // The address the server says its certificate covers, never the one this app dials.
    const web = reply.headers?.["x-ragon-lan-web"] ?? null;
    // The authority a person confirms when they sign in to this primary; an older one does not say it.
    const shown = reply.headers?.["x-ragon-authority"] ?? "";
    const authority = reply.status === 200 && /^[0-9a-f]{64}$/i.test(shown) ? shown.toLowerCase() : null;
    return { status: 200, body: { ok: true, pem: reply.status === 200 ? reply.body : null, web, authority } };
  }

  private async forwardBundleDownload(
    raw: Record<string, unknown>,
    target: AdminTarget | null,
  ): Promise<AdminAnswer> {
    const keys = Object.keys(raw).sort();
    let job: string;
    let node: string;
    try {
      if (keys.length !== 3 || keys[0] !== "job" || keys[1] !== "node" || keys[2] !== "type") {
        throw new AdminRefusal("unknown bundleDownload fields");
      }
      const vettedJob = vetAdminMessage({ type: "admin/job", job: raw.job });
      const vettedNode = vetAdminMessage({ type: "admin/jobs", node: raw.node, state: "ended" });
      job = String(vettedJob.job);
      node = String(vettedNode.node);
    } catch (error) {
      if (error instanceof AdminRefusal) {
        throw new AdminRefusal(`${ADMIN_TEXT["admin.refused"]} (${error.message})`);
      }
      throw error;
    }
    if (!target) throw new Error(ADMIN_TEXT["admin.notConnected"]);
    if (!/^https:\/\//i.test(target.url)) throw new Error(ADMIN_TEXT["admin.plainHttp"]);
    const ca = await this.caOf(target.nodeId);
    if (!ca) throw new Error(ADMIN_TEXT["admin.badPin"]);
    const base = new URL(target.url);
    base.pathname = `/api/admin/jobs/${encodeURIComponent(job)}/download`;
    base.search = "";
    base.hash = "";
    const body = JSON.stringify({ node });
    const headers: Record<string, string> = {
      Authorization: `Bearer ${target.token}`,
      Origin: ADMIN_ORIGIN,
      Accept: "application/gzip, application/json",
      "Content-Type": "application/json",
      "Content-Length": String(Buffer.byteLength(body)),
    };
    if (!this.sameSession(await this.target(), target)) throw new Error(ADMIN_TEXT["admin.notConnected"]);
    const reply = await this.transport({
      method: "POST",
      url: base.toString(),
      ca,
      node: target.nodeId,
      headers,
      body,
      maxBytes: ADMIN_BUNDLE_MAX,
    });
    if (!this.sameSession(await this.target(), target)) throw new Error(ADMIN_TEXT["admin.notConnected"]);
    if (reply.status === 200) {
      const bytes = reply.bodyBytes ?? Buffer.from(reply.body, "latin1");
      if (bytes.byteLength < 2 || bytes[0] !== 0x1f || bytes[1] !== 0x8b) {
        throw new Error(ADMIN_TEXT["admin.notJson"]);
      }
      const disp = reply.headers?.["content-disposition"] ?? "";
      const match = /filename="?([A-Za-z0-9._-]{1,128}\.tar\.gz)"?/i.exec(disp);
      const fileName = match ? match[1] : `ragon-support-${node}-${job}.tar.gz`;
      return {
        status: 200,
        body: {
          ok: true,
          fileName,
          bytesBase64: Buffer.from(bytes).toString("base64"),
        },
      };
    }
    let parsed: unknown = null;
    if (reply.body.length > 0) {
      try {
        parsed = JSON.parse(reply.body);
      } catch {
        throw new Error(ADMIN_TEXT["admin.notJson"]);
      }
    }
    return { status: reply.status, body: parsed };
  }

  private remember(nodeId: string, list: string, answer: unknown): void {
    const fields = answer as { items?: unknown; values?: unknown } | null;
    const items = Array.isArray(answer) ? answer : fields?.items ?? fields?.values;
    if (Array.isArray(items)) {
      const ids = items.map(item => typeof item === "string" ? item : (item as { id?: unknown } | null)?.id);
      this.lists.set(nodeId, { ...this.lists.get(nodeId), [list]: ids.filter((id): id is string => typeof id === "string" && id.length > 0) });
    }
  }
}
