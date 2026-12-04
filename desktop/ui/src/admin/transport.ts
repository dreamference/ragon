import type { AccountState } from "../account";
import { en, type Area } from "./english";
import { mockAudit, type AuditQuery } from "./pages/audit/auditSource";
import { createModelsMock, type ModelsMockOptions, type ModelsSnapshot } from "./pages/models/models";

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
export interface NodeInfo { id: string; name: string; state: "online" | "offline" | "unknown"; airgapped?: boolean }
export interface Action {
  id: string; area: Area; label: string; risk: "read" | "change" | "risky" | "danger";
  inputs: Record<string, { label: string; kind: string | string[] }>;
  cuts?: boolean;
  long?: boolean;
  network?: boolean;
  /** Raises the class for inputs the page can see (the early dialog); the primary's resolved risk decides. */
  when?: (inputs: Inputs) => "risky" | "danger" | undefined;
  effect: (node: string, inputs: Inputs) => string;
  command: (inputs: Inputs) => string;
}
export interface Request { node: string; action: string; inputs: Inputs }
export interface Job {
  id: string; node: string; action?: string; label: string;
  state: "running" | "done" | "failed" | "cancelled"; log: string[];
  progress?: number; bytesFetched?: number; totalBytes?: number; fields?: Record<string, unknown>;
}
export interface Result {
  summary: string; once?: Record<string, string>; job?: string;
  ok?: boolean; refused?: string; greyed?: boolean; reason?: string; fields?: Record<string, unknown>;
}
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
  jobVersion?(): number;
  watchJobs?(listener: () => void): () => void;
  cancel(id: string): void;
  /** Read-only catalogue calls (class 1, no step-up): `audit.search` and `audit.export` answer with audit lines. */
  read(node: string, action: "audit.search" | "audit.export", args: Record<string, string>): Promise<unknown>;
  /** Optional synchronous snapshot for in-memory preview and SSR tests; real hosts load via `run`. */
  modelsState?(node: string): ModelsSnapshot | undefined;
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
export function mockPrimary(options: { overlay?: boolean; models?: boolean | ModelsMockOptions } = {}): AdminTransport {
  const jobs: Job[] = [];
  let sequence = 0;
  const jobListeners = new Set<() => void>();
  let jobVersion = 0;
  const notifyJobs = () => {
    jobVersion += 1;
    for (const listener of jobListeners) listener();
  };
  const proofs = new Map<string, string>();
  const nodes: NodeInfo[] = [
    { id: "primary", name: en.primary, state: "online" }, { id: "member", name: en.member, state: "online" },
  ];
  const modelsMock = options.models
    ? createModelsMock(nodes, jobs, () => String(++sequence), typeof options.models === "object" ? options.models : {}, notifyJobs)
    : undefined;
  return {
    nodes, primary: nodes[0].id,
    catalogue: node => {
      const base = node === nodes[0].id ? actions :
        actions.filter(action => action.area !== "accounts").map(action => ({ ...action, cuts: false }));
      return modelsMock ? [...base, ...modelsMock.catalogue] : base;
    },
    picks: (node, list) => {
      const modelPicks = modelsMock?.picks(node, list);
      if (modelPicks) return modelPicks;
      return list === "node.user.list" ? [en.sampleAccount] : list === "node.user.channels" ? [en.sampleChannel] : [];
    },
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
      if (modelsMock) {
        const handled = modelsMock.handle(request);
        if (handled) return handled;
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
    jobVersion: () => jobVersion,
    watchJobs(listener) {
      jobListeners.add(listener);
      return () => { jobListeners.delete(listener); };
    },
    async read(node, action, args) {
      if (!nodes.some(item => item.id === node)) throw new Error(en.failed);
      const source = mockAudit();
      if (action === "audit.export") return source.exportLines(args.from ?? "", args.to ?? "");
      return source.search({ result: "any", ...args, from: args.from ?? "", to: args.to ?? "" } as AuditQuery);
    },
    modelsState: modelsMock ? node => modelsMock.snapshot(node) : undefined,
    cancel(id) { const job = jobs.find(item => item.id === id); if (job?.state === "running") { job.state = "cancelled"; notifyJobs(); } },
  };
}
