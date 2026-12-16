// The page's Admin messages that the node serves on /api/admin/v1, as HTTP requests, and their
// answers in the shape the page already reads. The choice is made from the message alone: a
// refusal by v1 is never tried again on the old route.
import { ADMIN_ROUTES, type AdminRoute, type OperationId } from "./generated/routes";
import { restRequest, type RestCall, type RestRequest } from "./restRequest";

export type AdminAnswer = { status: number; body: unknown };
export type Exchange = (request: RestRequest) => Promise<AdminAnswer>;

type Fields = Record<string, unknown>;

// v1 asks a mint for a scope the Keys page does not collect yet, and cannot confirm a fleet run.
const NOT_ON_V1 = new Set(["admin.key.mint", "fleet.run"]);
const RUN_KEYS = new Set(["action", "node", "inputs", "nonce", "stepUp"]);
const STEP_UP_KEYS = new Set(["action", "node", "inputsHash", "password"]);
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

function destructive(found: AdminRoute, inputs: Fields): boolean {
  return !!found.destructive || !!found.danger || !!found.dangerWhen?.some(rule =>
    rule.present ? inputs[rule.field] !== undefined : inputs[rule.field] === rule.equals);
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
  }
  const answer = await exchange(restRequest(call));
  const code = (answer.body as { error?: { code?: unknown } } | null)?.error?.code;
  if (answer.status === 428 && code === "step_up_required") {
    return { status: 428, body: { stepUp: "required", risk: dangerous ? "danger" : "risky" } };
  }
  return answer;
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

/** The answer over v1, or null for a message that still goes to its old route. */
export function sendOnV1(type: string, fields: Fields, exchange: Exchange): Promise<AdminAnswer> | null {
  if (type === "admin/pick" && typeof fields.node === "string" && typeof fields.list === "string") {
    return choices(fields.node, fields.list, exchange);
  }
  if (type === "admin/stepUp" && known(fields, STEP_UP_KEYS)) {
    return exchange(restRequest({ operation: "stepUp", inputs: fields }));
  }
  if (type !== "admin/run" || !known(fields, RUN_KEYS) || typeof fields.node !== "string") return null;
  const found = route(fields.action);
  if (!found || found.binding !== "catalogue" || NOT_ON_V1.has(fields.action as string)) return null;
  return run(fields, found, exchange);
}
