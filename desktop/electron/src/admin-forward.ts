// The desktop forwarder of Admin mode (ADMIN_UI §4.1, §4.4, §10.3; row A24).
//
// The page never opens a network connection: it sends `admin/*` messages through the one IPC channel,
// the main process checks each against the catalogue in `ragon-rs/web/policy.json` (`adminActions`,
// read through shared/policy.ts) and forwards it over HTTPS to the primary's `/api/admin/*` routes,
// under the node's certificate pin and with the signed-in token (aud `ragon-web`). The token and the
// pin stay here: the page gets the status and the JSON answer, never either. Another hop checks again.

import { createHash } from "node:crypto";
import https from "node:https";
import tls from "node:tls";

import { AdminRefusal, vetAdminMessage } from "../../shared/policy";
import { ADMIN_TEXT } from "./admin-text";

/** Where the primary is and what to present to it. `pin` is the SHA-256 of its certificate (hex, `sha256:` and colons allowed). */
export interface AdminTarget {
  url: string;
  pin: string;
  token: string;
}

export interface AdminRequest {
  method: "GET" | "POST";
  url: string;
  pin: string;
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

/** A pin as 64 lowercase hex digits, or null when it is not a SHA-256. */
export function normalizePin(pin: string): string | null {
  const hex = pin.trim().replace(/^sha256[:/]/i, "").replace(/:/g, "").toLowerCase();
  return /^[0-9a-f]{64}$/.test(hex) ? hex : null;
}

/** HTTPS to the primary under the pin: the certificate is compared before one byte of the request is written. */
export const pinnedHttps: AdminTransport = (request) =>
  new Promise((resolve, reject) => {
    const url = new URL(request.url);
    const pin = normalizePin(request.pin);
    if (url.protocol !== "https:") return reject(new Error(ADMIN_TEXT["admin.plainHttp"]));
    if (!pin) return reject(new Error(ADMIN_TEXT["admin.badPin"]));
    const host = url.hostname.replace(/^\[|\]$/g, "");
    const options: tls.ConnectionOptions = { host, port: Number(url.port || 443), rejectUnauthorized: false };
    if (!/^[0-9.]+$/.test(host) && !host.includes(":")) options.servername = host;
    const socket = tls.connect(options);
    const timer = setTimeout(() => socket.destroy(new Error(ADMIN_TEXT["admin.unreachable"])), ADMIN_TIMEOUT_MS);
    socket.once("error", (error) => {
      clearTimeout(timer);
      reject(error);
    });
    socket.once("secureConnect", () => {
      const raw = socket.getPeerCertificate().raw;
      const seen = raw ? createHash("sha256").update(raw).digest("hex") : "";
      if (seen !== pin) {
        socket.destroy();
        clearTimeout(timer);
        return reject(new Error(ADMIN_TEXT["admin.badPin"]));
      }
      const sent = https.request(
        { method: request.method, host, path: `${url.pathname}${url.search}`, headers: request.headers, createConnection: () => socket },
        (response) => {
          const parts: Buffer[] = [];
          let size = 0;
          response.on("data", (chunk: Buffer) => {
            size += chunk.length;
            if (size > ADMIN_REPLY_MAX) {
              socket.destroy();
              clearTimeout(timer);
              reject(new Error(ADMIN_TEXT["admin.tooLarge"]));
              return;
            }
            parts.push(chunk);
          });
          response.on("end", () => {
            clearTimeout(timer);
            resolve({ status: response.statusCode ?? 0, body: Buffer.concat(parts).toString("utf8") });
          });
        },
      );
      sent.once("error", (error) => {
        clearTimeout(timer);
        reject(error);
      });
      sent.end(request.body ?? undefined);
    });
  });

type Lists = Record<string, readonly string[]>;

export class AdminForwarder {
  /** The pick lists the primary last answered, by list id: a `pick:<list>` input is vetted against them. */
  private lists: Lists = {};

  constructor(
    private readonly target: () => Promise<AdminTarget | null>,
    private readonly transport: AdminTransport = pinnedHttps,
  ) {}

  /** Checks `message` against the catalogue, then forwards it. Refusals throw {@link AdminRefusal} before anything is sent. */
  async forward(message: unknown): Promise<AdminAnswer> {
    let vetted;
    try {
      vetted = vetAdminMessage(message, this.lists);
    } catch (error) {
      if (error instanceof AdminRefusal) throw new AdminRefusal(`${ADMIN_TEXT["admin.refused"]} (${error.message})`);
      throw error;
    }
    const type = String(vetted.type);
    const route = ROUTES[type];
    if (!route) throw new AdminRefusal(ADMIN_TEXT["admin.refused"]);
    const target = await this.target();
    if (!target) throw new Error(ADMIN_TEXT["admin.notConnected"]);
    if (!/^https:\/\//i.test(target.url)) throw new Error(ADMIN_TEXT["admin.plainHttp"]);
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
    const reply = await this.transport({ method: route.method, url: base.toString(), pin: target.pin, headers, body });
    let parsed: unknown = null;
    if (reply.body.length > 0) {
      try {
        parsed = JSON.parse(reply.body);
      } catch {
        throw new Error(ADMIN_TEXT["admin.notJson"]);
      }
    }
    if (type === "admin/pick" && reply.status === 200) this.remember(String(fields.list), parsed);
    return { status: reply.status, body: parsed };
  }

  private remember(list: string, answer: unknown): void {
    const items = Array.isArray(answer) ? answer : (answer as { items?: unknown; values?: unknown } | null)?.items ?? (answer as { values?: unknown } | null)?.values;
    if (Array.isArray(items)) this.lists = { ...this.lists, [list]: items.map((item) => (typeof item === "string" ? item : String((item as { id?: unknown })?.id ?? ""))).filter(Boolean) };
  }
}
