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
  /** Set when the person confirmed a destructive change (`true`, or an explicit snapshot/object target). */
  confirm?: boolean | string;
  /** The typed phrase and server ticket of a reviewed proposal. */
  review?: { ticket: string; phrase?: string };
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

export function restRequest(call: RestCall): RestRequest {
  const route: AdminRoute | undefined = Object.hasOwn(ADMIN_ROUTES, call.operation)
    ? ADMIN_ROUTES[call.operation]
    : undefined;
  if (!route) throw new Error("operation");
  const values: Record<string, string | undefined> = { ...call.params, nodeId: call.node };
  const path = route.path.replace(/\{(\w+)\}/g, (_, name: string) => segment(values[name] ?? ""));
  const inputs = Object.entries(call.inputs ?? {}).filter(([, value]) => value !== undefined);
  const headers: Record<string, string> = {};

  if (route.method === "GET") {
    if (call.confirm || call.review?.phrase !== undefined || call.stepUp) throw new Error("read");
    if (call.review) headers["Admin-Review"] = call.review.ticket;
    const query = new URLSearchParams();
    for (const [name, value] of inputs) {
      for (const item of Array.isArray(value) ? value : [value]) query.append(name, String(item));
    }
    const text = query.toString();
    return { method: route.method, url: `${PREFIX}${path}${text && `?${text}`}`, headers };
  }

  const body: Record<string, unknown> = Object.fromEntries(inputs);
  if (call.confirm) {
    const chosen = typeof call.confirm === "string"
      ? call.confirm
      : route.targetField === undefined
        ? undefined
        : body[route.targetField];
    const target = chosen === undefined ? call.node : chosen;
    if (!call.node || typeof target !== "string" || !target) throw new Error("target");
    body.confirm = { action: call.operation, nodeId: call.node, target };
  }
  if (call.review) {
    if (call.review.phrase !== undefined) body.confirmPhrase = call.review.phrase;
    headers["Admin-Review"] = call.review.ticket;
  }
  headers["Content-Type"] = "application/json";
  if (call.nonce) headers["Idempotency-Key"] = call.nonce;
  if (call.stepUp) headers["Admin-Step-Up"] = call.stepUp;
  return { method: route.method, url: `${PREFIX}${path}`, headers, body: JSON.stringify(body) };
}
