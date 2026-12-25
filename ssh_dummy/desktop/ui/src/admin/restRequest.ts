// Turns one Admin operation into its HTTP request, by the rules of /api/admin/v1: a read puts its
// inputs in the query (a list repeats its name), a change sends one flat JSON object.
import { ADMIN_ROUTES, type AdminRoute, type OperationId } from "./generated/routes";

export const PREFIX = "/api/admin/v1";

export interface RestCall {
  operation: OperationId;
  node?: string;
  inputs?: Record<string, unknown>;
  /** Path segments other than the node, such as an operation's id. */
  params?: Record<string, string>;
  /** The request id of a change; a retry sends the same one. */
  nonce?: string;
  stepUp?: string;
  /** Set when the person confirmed a destructive change on the named target (or a server-issued snapshot ID). */
  confirm?: boolean | string;
  /** The target the person confirmed, for the routes that take it in a header (account, devices). */
  confirmTarget?: string;
  /** The server ticket of a reviewed proposal, and the typed phrase when it asks for one. */
  review?: { ticket: string; phrase?: string };
  /** The node's name typed on the confirmation of a protection switched off; it rides in `confirm`. */
  nodeName?: string;
}

export interface RestRequest {
  method: AdminRoute["method"];
  url: string;
  headers: Record<string, string>;
  body?: string;
}

function segment(value: string): string {
  if (!value || value === "." || value === ".." || /[/?#]/.test(value)) throw new Error("path");
  // A colon starts a named action in these paths, so it never comes from a value.
  return encodeURIComponent(value);
}

// The server takes these from the body itself, so an input must never carry them.
const RESERVED = ["confirm", "confirmPhrase"];

function header(value: string): string {
  if (!value || /[\r\n]/.test(value)) throw new Error("header");
  return value;
}

export function restRequest(call: RestCall): RestRequest {
  const route: AdminRoute | undefined = Object.hasOwn(ADMIN_ROUTES, call.operation)
    ? ADMIN_ROUTES[call.operation]
    : undefined;
  if (!route) throw new Error("operation");
  return buildRequest(route, call);
}

export function buildRequest(route: AdminRoute, call: RestCall): RestRequest {
  const values: Record<string, string | undefined> = { ...call.params, nodeId: call.node };
  const path = route.path.replace(/\{(\w+)\}/g, (_, name: string) => segment(values[name] ?? ""));
  const inputs = Object.entries(call.inputs ?? {}).filter(([, value]) => value !== undefined);
  if (inputs.some(([name]) => RESERVED.includes(name))) throw new Error("reserved");
  const headers: Record<string, string> = {};
  const url = `${PREFIX}${path}`;

  if (route.method === "GET") {
    if (
      call.confirm ||
      call.confirmTarget !== undefined ||
      call.review?.phrase !== undefined ||
      call.nodeName !== undefined ||
      call.stepUp ||
      call.nonce
    ) {
      throw new Error("read");
    }
    if (call.review) {
      headers["Admin-Review"] = header(call.review.ticket);
    }
    const query = new URLSearchParams();
    for (const [name, value] of inputs) {
      for (const item of Array.isArray(value) ? value : [value]) query.append(name, String(item));
    }
    const text = query.toString();
    return { method: route.method, url: `${url}${text && `?${text}`}`, headers };
  }

  if (route.confirmHeader) {
    if (call.confirm || call.confirmTarget === undefined) throw new Error("target");
    headers["Admin-Confirm-Target"] = header(call.confirmTarget);
  } else if (call.confirmTarget !== undefined) {
    throw new Error("target");
  }
  if (call.nonce) headers["Idempotency-Key"] = call.nonce;
  if (call.stepUp) headers["Admin-Step-Up"] = call.stepUp;

  // A delete names everything in its path and headers; it has no body to carry inputs.
  if (route.method === "DELETE") {
    if (inputs.length || call.confirm || call.review || call.nodeName !== undefined) throw new Error("body");
    return { method: route.method, url, headers };
  }

  const body: Record<string, unknown> = Object.fromEntries(inputs);
  if (typeof call.confirm === "string") {
    if (!call.node || !call.confirm) throw new Error("target");
    body.confirm = { action: call.operation, nodeId: call.node, target: call.confirm };
  } else if (call.confirm) {
    // A fleet run is confirmed against a server-held selection, which no client can name without a snapshot ID.
    if (call.operation === "fleet.run") throw new Error("target");
    const chosen = route.targetField === undefined ? undefined : body[route.targetField];
    const target = chosen === undefined ? call.node : chosen;
    if (!call.node || typeof target !== "string" || !target) throw new Error("target");
    body.confirm = { action: call.operation, nodeId: call.node, target };
  }
  if (call.nodeName !== undefined) {
    if (!body.confirm) throw new Error("target");
    (body.confirm as Record<string, unknown>).nodeName = call.nodeName;
  }
  if (call.review) {
    headers["Admin-Review"] = header(call.review.ticket);
    if (call.review.phrase !== undefined) body.confirmPhrase = call.review.phrase;
  }
  headers["Content-Type"] = "application/json";
  return { method: route.method, url, headers, body: JSON.stringify(body) };
}
