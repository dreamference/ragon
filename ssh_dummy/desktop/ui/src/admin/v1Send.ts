// The page's Admin messages that the node serves on /api/admin/v1, as HTTP requests, and their
// answers in the shape the page already reads. The choice is made from the message alone: a
// refusal by v1 is never tried again on the old route.
import { ADMIN_ROUTES, type AdminRoute, type OperationId } from "./generated/routes";
import { isSidecarsActionId } from "./pages/sidecars/sidecars";
import { restRequest, type RestCall, type RestRequest } from "./restRequest";

export type AdminAnswer = { status: number; body: unknown };
export type Exchange = (request: RestRequest) => Promise<AdminAnswer>;

type Fields = Record<string, unknown>;

// The old route can confirm a fleet run and knows whether a pair code is for an admin (danger), and
// only its reply to a placement save says what an upgrade set aside (v1's Outcome has no fields).
const NOT_ON_V1 = new Set(["fleet.run", "signal.pair-code", "chat.pair-code", "placement.set"]);
// v1 takes these only when the `node` input is the node in the path.
const OWN_NODE = new Set(["diag.bundle", "energy.show", "backup.destinations", "services.restart",
  "storage.clean", "storage.usage", "quiet-hours.set"]);
const RUN_KEYS = new Set(["action", "node", "inputs", "nonce", "stepUp", "nodeName"]);
const STEP_UP_KEYS = new Set(["action", "node", "inputsHash", "password", "ask"]);
const GREYED = new Set(["command_refused", "cert_lifecycle_unavailable"]);
// The most choices one list is read to: 200 a page.
const MAX_PAGES = 50;

function route(action: unknown): AdminRoute | undefined {
  return typeof action === "string" && Object.hasOwn(ADMIN_ROUTES, action)
    ? ADMIN_ROUTES[action as OperationId]
    : undefined;
}

/** The inputs with every boolean the action knows, as the node hashes them for a step-up proof. */
export function withBools<T>(action: string, inputs: Record<string, T>): Record<string, T | boolean> {
  const bools = route(action)?.bools ?? [];
  return { ...Object.fromEntries(bools.map(name => [name, false])), ...inputs };
}

export function destructive(found: AdminRoute, inputs: Fields): boolean {
  return !!found.destructive || !!found.danger || !!found.dangerWhen?.some(rule =>
    rule.present ? inputs[rule.field] !== undefined && inputs[rule.field] !== false : inputs[rule.field] === rule.equals);
}

/** The confirm field of a destructive message that stays on the old route, naming its target as v1
 * does; a list target (node.migrate's secondaries) is named by its sorted ids joined with commas.
 * Pair codes also carry it: only the primary knows whether the user is an admin (danger), and the
 * route accepts a matching confirm when it resolves non-destructive. Nothing for any other safe
 * message, or one that carries its own confirmation. */
export function legacyConfirm(fields: Fields): { action: string; nodeId: string; target: string; nodeName?: string } | undefined {
  const found = route(fields.action);
  if (!found || found.binding !== "catalogue" || typeof fields.node !== "string" || fields.confirm !== undefined) return undefined;
  const inputs = (fields.inputs ?? {}) as Fields;
  if (!destructive(found, inputs) && fields.action !== "signal.pair-code" && fields.action !== "chat.pair-code") return undefined;
  const chosen = found.targetField ? inputs[found.targetField] : undefined;
  const ids = Array.isArray(chosen) && chosen.length > 0 && chosen.every(item => typeof item === "string")
    ? [...(chosen as string[])].sort().join(",")
    : undefined;
  const target = typeof chosen === "string" && chosen ? chosen : ids ?? fields.node;
  return { action: fields.action as string, nodeId: fields.node, target, ...(typeof fields.nodeName === "string" && { nodeName: fields.nodeName }) };
}

/** The message with its confirm field, for the old route. */
export function withLegacyConfirm<T extends Fields>(fields: T): Fields {
  const confirm = legacyConfirm(fields);
  // A typed node name travels only inside the confirmation, never as a field of the message.
  if (!confirm && !Object.hasOwn(fields, "nodeName")) return fields;
  const rest = Object.fromEntries(Object.entries(fields).filter(([key]) => key !== "nodeName"));
  return confirm ? { ...rest, confirm } : rest;
}

function known(fields: Fields, keys: Set<string>): boolean {
  return Object.keys(fields).every(key => keys.has(key));
}

async function run(fields: Fields, found: AdminRoute, exchange: Exchange): Promise<AdminAnswer> {
  const action = fields.action as OperationId;
  const inputs = (fields.inputs ?? {}) as Fields;
  const call: RestCall = { operation: action, node: fields.node as string, inputs };
  const dangerous = destructive(found, inputs);
  if (found.method !== "GET") {
    // The page's submit follows its own confirmation, so it names the target it showed.
    call.confirm = dangerous;
    call.nonce = fields.nonce as string;
    call.stepUp = fields.stepUp as string | undefined;
    if (typeof fields.nodeName === "string" && dangerous) call.nodeName = fields.nodeName;
  }
  const answer = await exchange(restRequest(call));
  const code = (answer.body as { error?: { code?: unknown } } | null)?.error?.code;
  if (answer.status === 428 && code === "step_up_required") {
    return { status: 428, body: { stepUp: "required", risk: dangerous ? "danger" : "risky" } };
  }
  // rest.rs turns a greyed answer (this platform or build cannot do it) into a 503 whose message
  // is the reason; the page shows that reason.
  if (answer.status === 503 && GREYED.has(code as string)) {
    const reason = (answer.body as { error: { message?: unknown } }).error.message;
    return { status: 200, body: { ok: false, result: { greyed: true, reason } } };
  }
  return answer.status === 200 || answer.status === 202
    ? legacyBody(answer.status, answer.body)
    : answer;
}

/** A v1 success body in the shape of the old route's. */
function legacyBody(status: number, body: unknown): AdminAnswer {
  const answered = (body ?? {}) as { id?: unknown; summary?: unknown; once?: unknown };
  // A 202 is an Operation, whose id is the job's; without one the job cannot be followed.
  if (status === 202) {
    return typeof answered.id === "string" && answered.id
      ? { status: 200, body: { ok: true, job: answered.id } }
      : { status: 502, body: null };
  }
  // Only what the Outcome schema declares. No action the page reads fields of answers as one.
  const result = { summary: answered.summary, ...(answered.once !== undefined && { once: answered.once }) };
  return { status: 200, body: { ok: true, result } };
}

async function choices(node: string, list: string, exchange: Exchange): Promise<AdminAnswer> {
  const request = restRequest({ operation: "choices", node, params: { list } });
  const items: unknown[] = [];
  let token = "";
  for (let page = 0; page < MAX_PAGES; page += 1) {
    const query = `?pageSize=200${token && `&pageToken=${encodeURIComponent(token)}`}`;
    const answer = await exchange({ ...request, url: `${request.url}${query}` });
    if (answer.status !== 200) return answer;
    const body = answer.body as { items?: { id?: unknown }[]; nextPageToken?: unknown } | null;
    if (!Array.isArray(body?.items)) return { status: 502, body: null };
    items.push(...body.items.map(item => item.id));
    if (typeof body.nextPageToken !== "string") return { status: 200, body: { items } };
    token = body.nextPageToken;
  }
  return { status: 502, body: null };
}

function servedByV1(fields: Fields, found: AdminRoute): boolean {
  const action = fields.action as string;
  const inputs = (fields.inputs ?? {}) as Fields;
  // v1 reshapes every other success body and drops fields the pages read.
  if (!found.answers || NOT_ON_V1.has(action)) return false;
  // Scoped mints belong to v1; older callers omit scope and use the legacy contract.
  if (action === "admin.key.mint" && !Object.hasOwn(inputs, "scope")) return false;
  // A v1 refusal keeps only a code and a message; these pages read more of the old body (the
  // sidecars' reason, a backup's greyed note).
  if (isSidecarsActionId(action) || action.startsWith("backup.")) return false;
  if (OWN_NODE.has(action) && inputs.node !== fields.node) return false;
  // v1 confirms one named target, and these name a list.
  return !(found.listTarget && destructive(found, inputs));
}

/** A step-up on v1. One for a request the Ask Ragon box prepared names its review in
 * `Admin-Review`, so the node audits it as the box's, with the administrator's words. */
export function stepUpRequest({ ask, ...inputs }: Fields): RestRequest {
  return restRequest({ operation: "stepUp", inputs, ...(typeof ask === "string" && { review: { ticket: ask } }) });
}

/** The two messages of the node pairing queue, or null for any other. */
export function pairingRequest(type: string, { node, id }: Fields): RestRequest | null {
  if (typeof node !== "string") return null;
  if (type === "admin/v1/pairingRequests") return restRequest({ operation: "pairingRequests", node });
  return type === "admin/v1/approvePairing" && typeof id === "string"
    ? restRequest({ operation: "approvePairing", node, params: { id } })
    : null;
}

/** The answer over v1, or null for a message that still goes to its old route. */
export function sendOnV1(type: string, fields: Fields, exchange: Exchange): Promise<AdminAnswer> | null {
  if (type === "admin/pick" && typeof fields.node === "string" && typeof fields.list === "string") {
    return choices(fields.node, fields.list, exchange);
  }
  const pairing = pairingRequest(type, fields);
  if (pairing) return exchange(pairing);
  if (type === "admin/stepUp" && known(fields, STEP_UP_KEYS)) {
    return exchange(stepUpRequest(fields));
  }
  if (type !== "admin/run" || !known(fields, RUN_KEYS) || typeof fields.node !== "string") return null;
  const found = route(fields.action);
  if (!found || found.binding !== "catalogue" || !servedByV1(fields, found)) return null;
  return run(fields, found, exchange);
}
