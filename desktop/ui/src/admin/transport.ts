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
export interface Result { summary: string; once?: Record<string, string>; job?: string }
/** The primary's answer to a run without a valid step-up token (spec 3.5): nothing ran. */
export interface StepUpRequired { stepUp: "required"; risk: "risky" | "danger" }
export const needsStepUp = (answer: Result | StepUpRequired): answer is StepUpRequired => "stepUp" in answer;
export interface AdminTransport {
  nodes: NodeInfo[];
  primary: string;
  catalogue(node: string): Action[];
  picks(node: string, list: string): string[];
  stepUp(request: Request, proof: string): Promise<string>;
  run(request: Request, token?: string): Promise<Result | StepUpRequired>;
  jobs(node: string): Job[];
  cancel(id: string): void;
  /** Read-only catalogue calls (class 1, no step-up): `audit.search` and `audit.export` answer with audit lines. */
  read(node: string, action: "audit.search" | "audit.export", args: Record<string, string>): Promise<unknown>;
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

// One in-memory primary per signed-in shell. No IPC, HTTP, storage or process execution.
// `overlay` stands in for the primary's own arrival-interface check: a risky action then needs step-up too.
export function mockPrimary(options: { overlay?: boolean } = {}): AdminTransport {
  const jobs: Job[] = [];
  let sequence = 0;
  const proofs = new Map<string, string>();
  const indexState = new Map<string, { paused: boolean; memoryMb: number }>();
  const nodes: NodeInfo[] = [
    { id: "primary", name: en.primary, state: "online" }, { id: "member", name: en.member, state: "online" },
  ];
  return {
    nodes, primary: nodes[0].id,
    catalogue: node => node === nodes[0].id ? actions :
      actions.filter(action => action.area !== "accounts").map(action => ({ ...action, cuts: false })),
    picks: (_node, list) => list === "node.user.list" ? [en.sampleAccount] : list === "node.user.channels" ? [en.sampleChannel] : [],
    async stepUp(request, proof) {
      if (!proof) throw new Error(en.failed);
      const token = String(++sequence);
      proofs.set(token, JSON.stringify(request));
      return token;
    },
    async run(request, token) {
      // The Indexes page's actions have no catalogue form: it is its own page and offers no folder.
      const indexAction = ["index.status", "index.pause", "index.resume", "index.budget", "index"].includes(request.action);
      const action = indexAction ? { id: request.action, area: "indexes", label: en.job, risk: "change" } as Action
        : this.catalogue(request.node).find(entry => entry.id === request.action);
      if (!nodes.some(node => node.id === request.node) || !action) throw new Error(en.failed);
      // The primary's resolved risk, never the page's: danger always, risky over the overlay.
      const resolved = request.inputs.role === "admin" && action.id === "node.user.invite" ? "danger" : action.risk;
      if (resolved === "danger" || (resolved === "risky" && options.overlay)) {
        if (token === undefined) return { stepUp: "required", risk: resolved };
        const bound = proofs.get(token);
        proofs.delete(token);
        if (bound !== JSON.stringify(request)) throw new Error(en.failed);
      }
      if (action.area === "indexes") {
        const state = indexState.get(request.node) ?? { paused: false, memoryMb: 8192 };
        indexState.set(request.node, state);
        if (action.id === "index.pause") state.paused = true;
        if (action.id === "index.resume") state.paused = false;
        if (action.id === "index.budget") state.memoryMb = Number(request.inputs.memory);
        if (action.id === "index.status") {
          return { summary: "", fields: { indexes: [{ name: "Code index", sizeBytes: 2048 }], ...state } };
        }
        if (action.id === "index") {
          if (state.paused) throw new Error(en.failed);
          const job: Job = { id: String(++sequence), node: request.node, label: action.label, state: "running", log: [] };
          jobs.push(job);
          return { summary: en.started, job: job.id };
        }
        return { summary: en.started };
      }
      // A reset link goes only to the person's own chat (RQ-27.2): the answer holds none.
      if (action.id === "node.user.reset") return { summary: en.resetSent(String(request.inputs.channel || en.sampleChannel)) };
      if (action.id === "node.user.invite") return { summary: en.started, once: { [en.inviteLink]: en.sampleInvite } };
      if (action.id === "server.stop") {
        const job: Job = { id: String(++sequence), node: request.node, label: action.label, state: "running", log: [en.jobLog] };
        jobs.push(job);
        return { summary: en.started, job: job.id };
      }
      const node = nodes.find(item => item.id === request.node)!;
      return { summary: en.page(en[node.state], node.name) };
    },
    jobs: node => jobs.filter(job => job.node === node),
    async read(node, action, args) {
      if (!nodes.some(item => item.id === node)) throw new Error(en.failed);
      const source = mockAudit();
      if (action === "audit.export") return source.exportLines(args.from ?? "", args.to ?? "");
      return source.search({ result: "any", ...args, from: args.from ?? "", to: args.to ?? "" } as AuditQuery);
    },
    cancel(id) { const job = jobs.find(item => item.id === id); if (job) job.state = "cancelled"; },
  };
}
