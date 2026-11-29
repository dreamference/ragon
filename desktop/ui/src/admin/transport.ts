import type { AccountState } from "../account";
import { en, type Area } from "./english";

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
  effect: (node: string, inputs: Inputs) => string;
  command: (inputs: Inputs) => string;
}
export interface Request { node: string; action: string; inputs: Inputs }
export interface Job { id: string; node: string; label: string; state: "running" | "cancelled"; log: string[] }
export interface Result { summary: string; once?: Record<string, string>; job?: string }
export interface AdminTransport {
  nodes: NodeInfo[];
  primary: string;
  catalogue(node: string): Action[];
  picks(node: string, list: string): string[];
  stepUp(request: Request, proof: string): Promise<string>;
  run(request: Request, token?: string): Promise<Result>;
  jobs(node: string): Job[];
  cancel(id: string): void;
}

const actions: Action[] = [
  { id: "status", area: "dashboard", label: en.summary, risk: "read", inputs: {},
    effect: node => en.page(en.summary, node), command: () => "ragon-admin status" },
  { id: "server.stop", area: "server", label: en.stop, risk: "risky", cuts: true,
    inputs: { port: { label: en.port, kind: "port?" } },
    effect: (node, inputs) => en.stopEffect(node, Number(inputs.port)),
    command: inputs => `ragon-admin server stop${inputs.port ? ` --port ${Number(inputs.port)}` : ""}` },
  { id: "node.user.reset", area: "accounts", label: en.reset, risk: "danger",
    inputs: { name: { label: en.name, kind: "pick:node.user.list" } },
    effect: (node, inputs) => en.resetEffect(String(inputs.name), node),
    command: inputs => `ragon-admin node user reset ${inputs.name || "<name>"}` },
];

// One in-memory primary per signed-in shell. No IPC, HTTP, storage or process execution.
export function mockPrimary(): AdminTransport {
  const jobs: Job[] = [];
  let sequence = 0;
  const proofs = new Map<string, string>();
  const nodes: NodeInfo[] = [
    { id: "primary", name: en.primary, state: "online" }, { id: "member", name: en.member, state: "online" },
  ];
  return {
    nodes, primary: nodes[0].id,
    catalogue: node => node === nodes[0].id ? actions :
      actions.filter(action => action.area !== "accounts").map(action => ({ ...action, cuts: false })),
    picks: (_node, list) => list === "node.user.list" ? [en.sampleAccount] : [],
    async stepUp(request, proof) {
      if (!proof) throw new Error(en.failed);
      const token = String(++sequence);
      proofs.set(token, JSON.stringify(request));
      return token;
    },
    async run(request, token) {
      const action = this.catalogue(request.node).find(entry => entry.id === request.action);
      if (!nodes.some(node => node.id === request.node) || !action) throw new Error(en.failed);
      if (action.risk === "danger") {
        const bound = proofs.get(token ?? "");
        proofs.delete(token ?? "");
        if (bound !== JSON.stringify(request)) throw new Error(en.failed);
        return { summary: en.resetResult, once: { [en.resetLink]: en.mockLink } };
      }
      if (action.id === "server.stop") {
        const job: Job = { id: String(++sequence), node: request.node, label: action.label, state: "running", log: [en.jobLog] };
        jobs.push(job);
        return { summary: en.started, job: job.id };
      }
      const node = nodes.find(item => item.id === request.node)!;
      return { summary: en.page(en[node.state], node.name) };
    },
    jobs: node => jobs.filter(job => job.node === node),
    cancel(id) { const job = jobs.find(item => item.id === id); if (job) job.state = "cancelled"; },
  };
}
