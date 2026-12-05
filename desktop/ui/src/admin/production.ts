import { en } from "./english";
import { parseNames, parseStatus } from "./pages/backups/backups";
import { backupsText } from "./pages/backups/english";
import type { Action, AdminTransport, Inputs, Job, NodeInfo, Request, Result, StepUpRequired } from "./transport";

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
  const match = /^admin\/(catalogue|nodes|pick|run|stepUp|cancel)$/.exec(type);
  if (!match) throw new Error(en.failed);
  const token = localStorage.getItem("ragon.account.token");
  const headers: Record<string, string> = { "Content-Type": "application/json", Accept: "application/json" };
  if (token) headers.Authorization = `Bearer ${token}`;
  const reply = await fetch(`/api/admin/${match[1]}`, {
    method: "POST", headers, body: JSON.stringify(fields), credentials: "same-origin", cache: "no-store", redirect: "error",
  });
  const body: unknown = reply.headers.get("content-type")?.includes("application/json") ? await reply.json() : null;
  return { status: reply.status, body };
}

function successful({ status, body }: Answer): ObjectValue {
  if (status < 200 || status >= 300) throw new Error(en.failed);
  return object(body);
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
    return { id: node.id, name: node.name, state };
  });
}

// The shared shell renders forms only for actions with their own presentation. The
// catalogue remains authoritative for which action ids are available on this primary.
const summary: Action = {
  id: "dashboard.summary", area: "dashboard", label: en.summary, risk: "read", inputs: {},
  effect: node => en.page(en.summary, node), command: () => "ragon-admin status",
};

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

export async function connectAdmin(send: Send, accounts: boolean): Promise<AdminTransport> {
  const [inventory, catalogue] = await Promise.all([
    send({ type: "admin/nodes" }).then(successful),
    send({ type: "admin/catalogue" }).then(successful),
  ]);
  const nodes = nodesFrom(inventory);
  if (nodes.length === 0) throw new Error(en.failed);
  const primary = nodes.some(node => node.id === inventory.primary) ? String(inventory.primary) : nodes[0].id;
  const actions = object(catalogue.actions);
  const available = [summary, ...backupActions].filter(action =>
    Object.hasOwn(actions, action.id) && object(actions[action.id]).risk === action.risk);
  const picks = new Map<string, string[]>();
  const jobs = new Map<string, Job>();
  const known = (node: string) => {
    if (!nodes.some(item => item.id === node)) throw new Error(en.failed);
  };
  const submit = async ({ action, node, inputs }: Request, stepUp?: string) => {
    known(node);
    if (!Object.hasOwn(actions, action)) throw new Error(en.failed);
    return send({ type: "admin/run", action, node, inputs: await encodeInputs(inputs), nonce: nonce(), ...(stepUp && { stepUp }) });
  };
  const read = async (node: string, action: string, inputs: Record<string, string | number>) => {
    if (!Object.hasOwn(actions, action) || object(actions[action]).risk !== "read") throw new Error(en.failed);
    const body = successful(await submit({ node, action, inputs }));
    if (body.ok !== true) throw new Error(en.failed);
    return object(body.result).fields;
  };
  return {
    nodes, primary,
    catalogue: () => available,
    picks: (node, list) => picks.get(JSON.stringify([node, list])) ?? [],
    async fetchPicks(node, list) {
      known(node);
      // These picks come from the selected node's backup reads. backup.list is a
      // picker identifier, and the node returns its inventory in backup.status.
      const values = list === "backup.destinations"
        ? parseNames({ summary: "", fields: object(await read(node, list, { node })) })
        : list === "backup.list"
          ? parseStatus({ summary: "", fields: object(await read(node, "backup.status", {})) })?.backups?.map(backup => backup.file) ?? []
          : successful(await send({ type: "admin/pick", node, list })).items;
      if (!Array.isArray(values) || !values.every(value => typeof value === "string")) throw new Error(en.failed);
      picks.set(JSON.stringify([node, list]), values);
      return values;
    },
    async stepUp({ node, action, inputs }, proof) {
      known(node);
      if (!accounts) return proof;
      const encoded = new TextEncoder().encode(JSON.stringify(await encodeInputs(inputs)));
      const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", encoded));
      const inputsHash = Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("");
      const { token } = successful(await send({ type: "admin/stepUp", node, action, inputsHash, password: proof }));
      if (typeof token !== "string") throw new Error(en.failed);
      return token;
    },
    async run(request, token): Promise<Result | StepUpRequired> {
      const reply = await submit(request, token);
      if (reply.status === 428) {
        const { stepUp, risk } = object(reply.body);
        if (stepUp === "required" && (risk === "risky" || risk === "danger")) return { stepUp, risk };
      }
      const body = successful(reply);
      if (body.ok === false && body.result != null) {
        const result = object(body.result);
        if (result.greyed === true && typeof result.reason === "string" && result.reason.trim()) {
          return { summary: result.reason, greyed: true };
        }
      }
      if (body.ok !== true) throw new Error(en.failed);
      if (typeof body.job === "string") {
        const label = request.action;
        jobs.set(body.job, { id: body.job, node: request.node, label, state: "running", log: [] });
        return { job: body.job, summary: en.started };
      }
      const result = object(body.result);
      const once = request.action.startsWith("backup.") || result.once == null ? undefined : Object.fromEntries(Object.entries(object(result.once)).filter(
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
    cancel(id) {
      const job = jobs.get(id);
      if (!job) return;
      void send({ type: "admin/cancel", job: id, nonce: nonce() }).then(successful)
        .then(body => { if (body.ok === true) job.state = "cancelled"; }).catch(() => {});
    },
  };
}
