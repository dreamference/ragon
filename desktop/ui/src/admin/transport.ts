import type { AccountState } from "../account";
import { en, type Area } from "./english";
import { mockAudit, type AuditQuery } from "./pages/audit/auditSource";

export type Session = Pick<AccountState, "reachable" | "accounts" | "local" | "signedIn" | "user" | "role" | "apiKey">;
export function canAdmin(s: Session | null): s is Session {
  return !!s?.reachable && !s.apiKey && (s.accounts ? s.signedIn && !!s.user && s.role === "admin" : s.local);
}

// The web Account page uses the same signed-in profile. A missing profile cannot attest locality.
export async function webSession(): Promise<Session | null> {
  const token = localStorage.getItem("ragon.account.token");
  if (!token) {
    const info = await fetch("/ragon/v1/info", { cache: "no-store" });
    if (!info.ok || (await info.json()).accounts !== false) return null;
    const setup = await fetch("/ragon/v1/setup", { cache: "no-store" });
    if (!setup.ok || (await setup.json()).local !== true) return null;
    return { accounts: false, local: true, signedIn: false, reachable: true, apiKey: false, role: null, user: null };
  }
  if (token.startsWith("sk-ragon-")) return null;
  const reply = await fetch("/ragon/v1/users/me", {
    headers: { Authorization: `Bearer ${token}` }, cache: "no-store", redirect: "error",
  });
  if (!reply.ok) return null;
  const profile = await reply.json();
  if (typeof profile.username !== "string" || profile.service || profile.forwarder) return null;
  return { accounts: true, local: false, signedIn: true, reachable: true, apiKey: false,
    role: profile.role, user: profile.username };
}

export type Inputs = Record<string, string | boolean | number | File>;
export interface NodeInfo { id: string; name: string; state: "online" | "offline" | "unknown" }
export interface Action {
  id: string; area: Area; label: string; risk: "read" | "change" | "risky" | "danger";
  inputs: Record<string, { label: string; kind: string | string[] }>;
  cuts?: boolean;
  /** Raises the class for inputs the page can see (the early dialog); the primary's resolved risk decides. */
  when?: (inputs: Inputs) => "risky" | "danger" | undefined;
  effect: (node: string, inputs: Inputs) => string;
  command: (inputs: Inputs) => string;
}
export interface Request { node: string; action: string; inputs: Inputs }
export interface Job { id: string; node: string; label: string; state: "running" | "cancelled"; log: string[] }
export interface Result { summary: string; fields?: Record<string, unknown>; once?: Record<string, string>; job?: string }
/** The primary's answer to a run without a valid step-up token (spec 3.5): nothing ran. */
export interface StepUpRequired { stepUp: "required"; risk: "risky" | "danger" }
export const needsStepUp = (answer: Result | StepUpRequired): answer is StepUpRequired => "stepUp" in answer;
export type ReadAction = "audit.search" | "audit.export" | "dashboard.summary" | "metrics.history" | "alerts.list";
export interface AdminTransport {
  nodes: NodeInfo[];
  primary: string;
  catalogue(node: string): Action[];
  picks(node: string, list: string): string[];
  stepUp(request: Request, proof: string): Promise<string>;
  run(request: Request, token?: string): Promise<Result | StepUpRequired>;
  jobs(node: string): Job[];
  cancel(id: string): void;
  /** Read-only catalogue calls (class 1, no step-up): audit, dashboard summary, metrics and alerts. */
  read(node: string, action: ReadAction, args: Record<string, string>): Promise<unknown>;
}

export const inputRisk = (action: Action, inputs: Inputs): Action["risk"] => action.when?.(inputs) ?? action.risk;

const actions: Action[] = [
  { id: "status", area: "dashboard", label: en.summary, risk: "read", inputs: {},
    effect: node => en.page(en.summary, node), command: () => "ragon-admin status" },
  { id: "server.stop", area: "server", label: en.stop, risk: "risky", cuts: true,
    inputs: { port: { label: en.port, kind: "port?" } },
    effect: (node, inputs) => en.stopEffect(node, Number(inputs.port)),
    command: inputs => `ragon-admin server stop${inputs.port ? ` --port ${Number(inputs.port)}` : ""}` },
  { id: "node.user.reset", area: "accounts", label: en.reset, risk: "danger",
    inputs: { name: { label: en.name, kind: "pick:node.user.list" }, channel: { label: en.channel, kind: "pick:node.user.channels?" } },
    effect: (node, inputs) => en.resetEffect(String(inputs.name), node),
    command: inputs => `ragon-admin node user reset ${inputs.name || "<name>"}` },
  { id: "node.user.invite", area: "accounts", label: en.invite, risk: "change",
    when: inputs => inputs.role === "admin" ? "danger" : undefined,
    inputs: { role: { label: en.role, kind: ["user", "admin"] } },
    effect: (node, inputs) => en.inviteEffect(String(inputs.role), node),
    command: inputs => `ragon-admin node user invite --role ${inputs.role || "<role>"}` },
];

const sampleSeries = (seed: number) => Array.from({ length: 12 }, (_, idx) => ({
  ts: 1_764_800_000 + idx * 300,
  sessions: (idx + seed) % 5,
  tokens_per_sec: 32 + ((idx * 7 + seed * 3) % 24),
  mem_used_bytes: (72 + ((idx + seed) % 12)) * 1e9,
  mem_total_bytes: 128 * 1e9,
  temp_c: 48 + ((idx + seed * 2) % 9),
  disk_used_bytes: (420 + idx * 2) * 1e9,
  disk_total_bytes: 1000 * 1e9,
  watts: 62 + ((idx * 5 + seed * 4) % 28),
}));

// One in-memory primary per signed-in shell. No IPC, HTTP, storage or process execution.
// `overlay` stands in for the primary's own arrival-interface check: a risky action then needs step-up too.
export function mockPrimary(options: { overlay?: boolean } = {}): AdminTransport {
  const jobs: Job[] = [];
  let sequence = 0;
  const proofs = new Map<string, string>();
  const nodes: NodeInfo[] = [
    { id: "primary", name: en.primary, state: "online" }, { id: "member", name: en.member, state: "online" },
  ];
  const tagMap = new Map<string, string[]>([["primary", ["core", "gb10"]], ["member", ["gb10"]]]);
  return {
    nodes, primary: nodes[0].id,
    catalogue: node => node === nodes[0].id ? actions :
      actions.filter(action => action.area !== "accounts").map(action => ({ ...action, cuts: false })),
    picks: (_node, list) => list === "node.user.list" ? [en.sampleAccount]
      : list === "node.user.channels" ? [en.sampleChannel]
      : list === "node.list" ? nodes.map(item => item.id) : [],
    async stepUp(request, proof) {
      if (!proof) throw new Error(en.failed);
      const token = String(++sequence);
      proofs.set(token, JSON.stringify(request));
      return token;
    },
    async run(request, token) {
      const action = this.catalogue(request.node).find(entry => entry.id === request.action);
      if (!nodes.some(node => node.id === request.node) || !action) throw new Error(en.failed);
      // The primary's resolved risk, never the page's: danger always, risky over the overlay.
      const resolved = inputRisk(action, request.inputs);
      if (resolved === "danger" || (resolved === "risky" && options.overlay)) {
        if (token === undefined) return { stepUp: "required", risk: resolved };
        const bound = proofs.get(token);
        proofs.delete(token);
        if (bound !== JSON.stringify(request)) throw new Error(en.failed);
      }
      // A reset link goes only to the person's own chat (RQ-27.2): the answer holds none.
      if (action.id === "node.user.reset") return { summary: en.resetSent(String(request.inputs.channel || en.sampleChannel)) };
      if (action.id === "node.user.invite") return { summary: en.started, once: { [en.inviteLink]: en.sampleInvite } };
      if (action.id === "fleet.tag.set") {
        const target = String(request.inputs.node || request.node);
        const tag = String(request.inputs.tag || "").trim();
        if (!tag || !nodes.some(item => item.id === target)) throw new Error(en.failed);
        const next = Array.from(new Set([...(tagMap.get(target) ?? []), tag])).sort();
        tagMap.set(target, next);
        return { summary: `Tag \`${tag}\` set.`, fields: { node: target, tags: next } };
      }
      if (action.id === "fleet.tag.remove") {
        const target = String(request.inputs.node || request.node);
        const tag = String(request.inputs.tag || "").trim();
        const next = (tagMap.get(target) ?? []).filter(item => item !== tag);
        tagMap.set(target, next);
        return { summary: `Tag \`${tag}\` removed.`, fields: { node: target, tags: next } };
      }
      if (action.id === "fleet.run") {
        const tag = String(request.inputs.tag || "");
        const targets = tag ? nodes.filter(item => (tagMap.get(item.id) ?? []).includes(tag)) : nodes;
        const wrapped = String(request.inputs.action || "status");
        const job: Job = {
          id: String(++sequence), node: request.node, label: `${action.label}: ${wrapped}`,
          state: "running", log: targets.map(item => `${item.name}: ${wrapped} ok`),
        };
        jobs.push(job);
        return { summary: `${targets.length} of ${targets.length} nodes done.`, job: job.id };
      }
      if (action.id === "server.stop" || action.id === "storage.clean" || action.id === "backup.now" || action.id === "update.run") {
        const job: Job = { id: String(++sequence), node: request.node, label: action.label, state: "running", log: [en.jobLog] };
        jobs.push(job);
        return { summary: en.started, job: job.id };
      }
      const node = nodes.find(item => item.id === request.node)!;
      return { summary: en.page(en[node.state], node.name) };
    },
    jobs: node => jobs.filter(job => job.node === node),
    async read(node, action, args) {
      const target = nodes.find(item => item.id === node);
      if (!target) throw new Error(en.failed);
      if (action === "dashboard.summary") {
        const primaryNode = node === nodes[0].id;
        const series = sampleSeries(primaryNode ? 1 : 3);
        const fleetTags = Object.fromEntries(Array.from(tagMap.entries()));
        return {
          nodeId: node, up: target.state === "online", version: "0.9.10", platform: "Linux",
          airgapped: false, model: "qwen3.8-27b-nvfp4-dflash2", serverUp: target.state === "online",
          sessions: primaryNode ? 2 : 1,
          memory: { usedGb: primaryNode ? 84 : 76, totalGb: 128, availableGb: primaryNode ? 44 : 52 },
          gpu: { name: "NVIDIA GB10", inUse: true },
          temperatureC: primaryNode ? 54 : 51, watts: primaryNode ? 78 : 68,
          disk: { freeGb: primaryNode ? 580 : 610, totalGb: 1000 },
          lastBackup: { state: "ok", when: "2026-12-04", detail: "" },
          bridges: { signal: primaryNode, telegram: primaryNode, matrix: false },
          tags: tagMap.get(node) ?? [], fleetTags, history: series, problems: [],
        };
      }
      if (action === "metrics.history") {
        return { node, period: args.period ?? "24h", series: sampleSeries(node === nodes[0].id ? 1 : 3) };
      }
      if (action === "alerts.list") return { alerts: [] };
      const source = mockAudit();
      if (action === "audit.export") return source.exportLines(args.from ?? "", args.to ?? "");
      return source.search({ result: "any", ...args, from: args.from ?? "", to: args.to ?? "" } as AuditQuery);
    },
    cancel(id) { const job = jobs.find(item => item.id === id); if (job) job.state = "cancelled"; },
  };
}
