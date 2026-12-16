// The desktop forwarder of Admin mode (ADMIN_UI §4.1, §4.4, §10.3; row A24).
//
// The page never opens a network connection: it sends `admin/*` messages through the one IPC channel,
// the main process checks each against the catalogue in `ragon-rs/web/policy.json` (`adminActions`,
// read through shared/policy.ts) and forwards it over HTTPS to the primary's `/api/admin/*` routes,
// under the node's pinned CA and with the signed-in token (aud `ragon-web`). The token and the
// pin stay here: the page gets the status and the JSON answer, never either. Another hop checks again.

import https from "node:https";
import tls from "node:tls";

import { AdminRefusal, vetAdminMessage } from "../../shared/policy";
import type { RestRequest } from "../../ui/src/admin/restRequest";
import { sendOnV1 } from "../../ui/src/admin/v1Send";
import { ADMIN_TEXT } from "./admin-text";

/** Where the primary is and what to present to it: its node id names the pinned CA that its certificate must chain to. */
export interface AdminTarget {
  url: string;
  nodeId: string;
  token: string;
}

export interface AdminRequest {
  method: RestRequest["method"];
  url: string;
  /** The pinned CA (PEM) of the primary node: the trust root of this one request. */
  ca: string;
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
}

/** The message type to the route on the primary: the method and the last path part. */
const ROUTES: Readonly<Record<string, { method: "GET" | "POST"; path: string }>> = {
  "admin/catalogue": { method: "GET", path: "catalogue" },
  "admin/nodes": { method: "GET", path: "nodes" },
  "admin/run": { method: "POST", path: "run" },
  "admin/stepUp": { method: "POST", path: "stepUp" },
  "admin/jobs": { method: "GET", path: "jobs" },
  "admin/job": { method: "GET", path: "job" },
  "admin/cancel": { method: "POST", path: "cancel" },
  "admin/logTicket": { method: "POST", path: "logTicket" },
  "admin/audit": { method: "GET", path: "audit" },
  "admin/pick": { method: "GET", path: "pick" },
};

/** The old route of the primary for `path`, one place for what v1 has not replaced. */
const oldRoute = (path: string): string => `/api/admin/${path}`;

export const ADMIN_ORIGIN = "app://-";
export const ADMIN_REPLY_MAX = 4 * 1024 * 1024;
export const ADMIN_BUNDLE_MAX = 16 * 1024 * 1024;
export const ADMIN_TIMEOUT_MS = 30_000;

/** HTTPS to the primary: the certificate must chain to the pinned CA and carry the dialled name, checked before one byte is written. */
export const pinnedHttps: AdminTransport = (request) =>
  new Promise((resolve, reject) => {
    const url = new URL(request.url);
    if (url.protocol !== "https:") return reject(new Error(ADMIN_TEXT["admin.plainHttp"]));
    if (!request.ca) return reject(new Error(ADMIN_TEXT["admin.badPin"]));
    const host = url.hostname.replace(/^\[|\]$/g, "");
    const options: tls.ConnectionOptions = { host, port: Number(url.port || 443), ca: [request.ca], rejectUnauthorized: true };
    if (!/^[0-9.]+$/.test(host) && !host.includes(":")) options.servername = host;
    let settled = false;
    const finish = (done: () => void): void => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      done();
    };
    const fail = (message: string): void => finish(() => reject(new Error(message)));
    const socket = tls.connect(options);
    const timer = setTimeout(() => {
      fail(ADMIN_TEXT["admin.unreachable"]);
      socket.destroy();
    }, ADMIN_TIMEOUT_MS);
    socket.once("error", (error) => {
      const code = (error as NodeJS.ErrnoException).code ?? "";
      fail(/CERT|SELF_SIGNED|UNABLE_TO|ERR_TLS|HOSTNAME/i.test(code) ? ADMIN_TEXT["admin.badPin"] : ADMIN_TEXT["admin.unreachable"]);
    });
    socket.once("secureConnect", () => {
      if (!socket.authorized) {
        socket.destroy();
        return fail(ADMIN_TEXT["admin.badPin"]);
      }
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
              ...(request.maxBytes !== undefined ? { bodyBytes: new Uint8Array(combined), headers: responseHeaders } : {}),
            });
          }));
          // A reset after the headers never ends the body: settle on every way it can stop.
          response.on("aborted", () => fail(ADMIN_TEXT["admin.unreachable"]));
          response.on("error", () => fail(ADMIN_TEXT["admin.unreachable"]));
          response.on("close", () => fail(ADMIN_TEXT["admin.unreachable"]));
        },
      );
      sent.once("error", () => fail(ADMIN_TEXT["admin.unreachable"]));
      sent.end(request.body ?? undefined);
    });
  });

type Lists = Record<string, readonly string[]>;

export class AdminForwarder {
  private session: AdminTarget | null = null;
  private readonly lists = new Map<string, Lists>();

  constructor(
    private readonly target: () => Promise<AdminTarget | null>,
    private readonly transport: AdminTransport = pinnedHttps,
    private readonly caOf: (nodeId: string) => Promise<string | null> = async () => null,
  ) {}

  /** Checks `message` against the catalogue, then forwards it. Refusals throw {@link AdminRefusal} before anything is sent. */
  async forward(message: unknown): Promise<AdminAnswer> {
    const target = await this.target();
    if (!this.sameSession(target)) {
      this.lists.clear();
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
    // What v1 serves for the page goes there, with the same rules as the web page. A primary
    // without v1 is not tried again on the old route: it has to be updated.
    const onV1 = sendOnV1(type, fields, async (request) => {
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
      const query = new URLSearchParams();
      let body: string | null = null;
      if (route.method === "GET") {
        for (const [name, value] of Object.entries(fields)) {
          if (value !== undefined && value !== null) query.set(name, typeof value === "string" ? value : JSON.stringify(value));
        }
      } else {
        body = JSON.stringify(fields);
      }
      const path = `${oldRoute(route.path)}${query.size ? `?${query}` : ""}`;
      answer = await this.exchange(target, ca, route.method, path, body === null ? {} : { "Content-Type": "application/json" }, body);
    }
    if (type === "admin/pick" && answer.status === 200 && this.sameSession(target)) {
      this.remember(String(fields.node), String(fields.list), answer.body);
    }
    return answer;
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
    const reply = await this.transport({ method, url: new URL(path, target.url).toString(), ca, headers, body });
    if (!this.sameSession(await this.target(), target)) throw new Error(ADMIN_TEXT["admin.notConnected"]);
    let parsed: unknown = null;
    if (reply.body.length > 0) {
      try {
        parsed = JSON.parse(reply.body);
      } catch {
        // The node's 404 is plain text ("Not found."), and it says nothing a body would add.
        if (reply.status !== 404) throw new Error(ADMIN_TEXT["admin.notJson"]);
      }
    }
    return { status: reply.status, body: parsed };
  }

  private sameSession(target: AdminTarget | null, other = this.session): boolean {
    return target?.nodeId === other?.nodeId && target?.url === other?.url && target?.token === other?.token;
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
