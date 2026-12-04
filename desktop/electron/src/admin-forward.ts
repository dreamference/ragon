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
import { ADMIN_TEXT } from "./admin-text";

/** Where the primary is and what to present to it: its node id names the pinned CA that its certificate must chain to. */
export interface AdminTarget {
  url: string;
  nodeId: string;
  token: string;
}

export interface AdminRequest {
  method: "GET" | "POST";
  url: string;
  /** The pinned CA (PEM) of the primary node: the trust root of this one request. */
  ca: string;
  headers: Record<string, string>;
  body: string | null;
}

export interface AdminReply {
  status: number;
  body: string;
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

export const ADMIN_ORIGIN = "app://-";
export const ADMIN_REPLY_MAX = 4 * 1024 * 1024;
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
          response.on("data", (chunk: Buffer) => {
            size += chunk.length;
            if (size > ADMIN_REPLY_MAX) {
              socket.destroy();
              fail(ADMIN_TEXT["admin.tooLarge"]);
              return;
            }
            parts.push(chunk);
          });
          response.on("end", () => finish(() => resolve({ status: response.statusCode ?? 0, body: Buffer.concat(parts).toString("utf8") })));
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
    const base = new URL(target.url);
    base.pathname = `/api/admin/${route.path}`;
    base.search = "";
    base.hash = "";
    let body: string | null = null;
    if (route.method === "GET") {
      for (const [name, value] of Object.entries(fields)) {
        if (value !== undefined && value !== null) base.searchParams.set(name, typeof value === "string" ? value : JSON.stringify(value));
      }
    } else {
      body = JSON.stringify(fields);
    }
    const headers: Record<string, string> = { Authorization: `Bearer ${target.token}`, Origin: ADMIN_ORIGIN, Accept: "application/json" };
    if (body !== null) {
      headers["Content-Type"] = "application/json";
      headers["Content-Length"] = String(Buffer.byteLength(body));
    }
    if (!this.sameSession(await this.target(), target)) throw new Error(ADMIN_TEXT["admin.notConnected"]);
    const reply = await this.transport({ method: route.method, url: base.toString(), ca, headers, body });
    if (!this.sameSession(await this.target(), target)) throw new Error(ADMIN_TEXT["admin.notConnected"]);
    let parsed: unknown = null;
    if (reply.body.length > 0) {
      try {
        parsed = JSON.parse(reply.body);
      } catch {
        throw new Error(ADMIN_TEXT["admin.notJson"]);
      }
    }
    if (type === "admin/pick" && reply.status === 200 && this.sameSession(target)) {
      this.remember(String(fields.node), String(fields.list), parsed);
    }
    return { status: reply.status, body: parsed };
  }

  private sameSession(target: AdminTarget | null, other = this.session): boolean {
    return target?.nodeId === other?.nodeId && target?.url === other?.url && target?.token === other?.token;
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
