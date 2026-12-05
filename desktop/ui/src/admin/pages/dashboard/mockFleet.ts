import { vetAdminInputs } from "../../../../../shared/policy";
import { en } from "../../english";
import { inputRisk, mockPrimary, type Action, type AdminTransport, type Job, type NodeInfo, type Request } from "../../transport";
import type { AlertRow, MetricSample, RawProblem } from "./dashboardModel";

const fleetActions: Action[] = [
  { id: "fleet.tag.set", area: "nodes", label: en.tagSet, risk: "change",
    inputs: { node: { label: en.targetNode, kind: "pick:node.list" }, tag: { label: en.tag, kind: "name" } },
    effect: (_node, inputs) => en.tagSetEffect(String(inputs.tag || "<tag>"), String(inputs.node || "<node>")),
    command: inputs => `ragon-admin admin-exec # fleet.tag.set ${inputs.node || "<node>"} ${inputs.tag || "<tag>"}` },
  { id: "fleet.tag.remove", area: "nodes", label: en.tagRemove, risk: "change",
    inputs: { node: { label: en.targetNode, kind: "pick:node.list" }, tag: { label: en.tag, kind: "name" } },
    effect: (_node, inputs) => en.tagRemoveEffect(String(inputs.tag || "<tag>"), String(inputs.node || "<node>")),
    command: inputs => `ragon-admin admin-exec # fleet.tag.remove ${inputs.node || "<node>"} ${inputs.tag || "<tag>"}` },
  { id: "fleet.run", area: "nodes", label: en.fleetRun, risk: "read",
    when: inputs => inputs.action === "update.run" ? "risky" : undefined,
    inputs: { action: { label: en.fleetAction, kind: ["status", "host.check", "update.run"] },
      inputs: { label: en.fleetAction, kind: "inputs" }, tag: { label: en.tag, kind: "name?" },
      nodes: { label: en.targetNode, kind: "list:pick:node.list?" } },
    effect: (_node, inputs) => en.fleetRunEffect(String(inputs.action || "status"), String(inputs.tag || "selected nodes")),
    command: inputs => `ragon-admin admin-exec # fleet.run ${inputs.action || "status"}` },
  { id: "storage.clean", area: "storage", label: en.cleanStorage, risk: "change",
    inputs: { node: { label: en.targetNode, kind: "pick:node.list" },
      kind: { label: en.cleanKind, kind: ["caches", "rotatedLogs", "unusedImages"] } },
    effect: (node, inputs) => en.cleanEffect(String(inputs.kind || "caches"), node),
    command: inputs => `ragon-admin storage clean --kind ${inputs.kind || "caches"}` },
  { id: "backup.now", area: "backups", label: en.backupNow, risk: "change",
    inputs: { nodes: { label: en.targetNode, kind: "list:pick:node.list?" } },
    effect: node => en.backupEffect(node),
    command: () => "ragon-admin backup now" },
  { id: "update.run", area: "updates", label: en.updateRun, risk: "risky", cuts: true, inputs: {},
    effect: node => en.updateEffect(node),
    command: () => "ragon-admin update" },
];

export interface MockNodeOverride {
  id?: string;
  name?: string;
  state?: NodeInfo["state"];
  paired?: boolean;
  up?: boolean;
  version?: string;
  platform?: string;
  model?: string | null;
  serverUp?: boolean;
  sessions?: number;
  usedGb?: number;
  totalGb?: number;
  gpuName?: string | null;
  gpuInUse?: boolean;
  temperatureC?: number | null;
  watts?: number | null;
  freeDiskGb?: number;
  totalDiskGb?: number;
  backupState?: "ok" | "failed" | "none";
  backupWhen?: string | null;
  bridges?: { signal: boolean; telegram: boolean; discord?: boolean; matrix: boolean };
  tags?: string[];
  certDaysLeft?: number | null;
  problems?: RawProblem[];
  delayPromise?: Promise<void>;
}

export interface MockFleetOptions {
  overlay?: boolean;
  overrides?: Record<number, MockNodeOverride>;
  alerts?: AlertRow[];
}

function makeSeries(seed: number, count = 8): MetricSample[] {
  return Array.from({ length: count }, (_, idx) => ({
    ts: 1_764_800_000 + idx * 300,
    sessions: (seed + idx) % 6,
    tokens_per_sec: 28 + ((seed * 5 + idx * 7) % 30),
    mem_used_bytes: (64 + ((seed * 3 + idx * 2) % 48)) * 1e9,
    mem_total_bytes: 128 * 1e9,
    temp_c: 46 + ((seed + idx) % 14),
    disk_used_bytes: (300 + ((seed * 11 + idx * 5) % 400)) * 1e9,
    disk_total_bytes: 1000 * 1e9,
    watts: 58 + ((seed * 4 + idx * 3) % 36),
  }));
}

/** Builds an in-memory `AdminTransport` of `count` nodes (e.g. 3 or 50) for T15 tests. */
export function mockFleet(count: number, options: MockFleetOptions = {}) {
  const base = mockPrimary({ overlay: options.overlay });
  const nodes: NodeInfo[] = Array.from({ length: count }, (_, index) => {
    const custom = options.overrides?.[index];
    const id = custom?.id ?? (index === 0 ? "primary" : `node-${String(index).padStart(2, "0")}`);
    const name = custom?.name ?? (index === 0 ? "Primary" : `Node ${String(index).padStart(2, "0")}`);
    return { id, name, state: custom?.state ?? "online" };
  });

  const tagMap = new Map<string, string[]>();
  const nodeConfigs = new Map<string, MockNodeOverride>();
  nodes.forEach((node, index) => {
    const custom = options.overrides?.[index] ?? {};
    nodeConfigs.set(node.id, custom);
    const defaultTags = index === 0 ? ["core", "gb10"] : index % 2 === 0 ? ["batch", "gb10"] : ["interactive"];
    tagMap.set(node.id, [...(custom.tags ?? defaultTags)].sort());
  });

  let activeAlerts: AlertRow[] = [...(options.alerts ?? [])];
  const calls: Request[] = [];
  const readCalls: { node: string; action: string; args: Record<string, string | number | boolean> }[] = [];
  const jobs: Job[] = [];
  let sequence = 0;
  const proofs = new Map<string, string>();
  const baseCatalogue = [...base.catalogue(base.primary), ...fleetActions];

  const transport: AdminTransport = {
    nodes,
    primary: nodes[0].id,
    catalogue: nodeId => nodeId === nodes[0].id
      ? baseCatalogue
      : baseCatalogue.filter(action => action.area !== "accounts").map(action => ({ ...action, cuts: false })),
    picks: (_node, list) => list === "node.list" ? nodes.map(n => n.id) : base.picks(base.primary, list),
    async stepUp(request, proof) {
      if (!proof) throw new Error("step-up");
      const token = `tok-${++sequence}`;
      proofs.set(token, JSON.stringify(request));
      return token;
    },
    async run(request, token) {
      const action = this.catalogue(request.node).find(entry => entry.id === request.action);
      if (!nodes.some(item => item.id === request.node) || !action) throw new Error("refused");
      vetAdminInputs(action.id, request.inputs, { "node.list": nodes.map(node => node.id) });
      const resolved = inputRisk(action, request.inputs);
      if (resolved === "danger" || (resolved === "risky" && options.overlay)) {
        if (token === undefined) return { stepUp: "required", risk: resolved };
        const bound = proofs.get(token);
        proofs.delete(token);
        if (bound !== JSON.stringify(request)) throw new Error("unbound");
      }
      calls.push(request);
      if (action.id === "fleet.tag.set") {
        const target = String(request.inputs.node);
        const tag = String(request.inputs.tag);
        const next = Array.from(new Set([...(tagMap.get(target) ?? []), tag])).sort();
        tagMap.set(target, next);
        return { summary: `Tag \`${tag}\` set.`, fields: { node: target, tags: next } };
      }
      if (action.id === "fleet.tag.remove") {
        const target = String(request.inputs.node);
        const tag = String(request.inputs.tag);
        const next = (tagMap.get(target) ?? []).filter(item => item !== tag);
        if (next.length) tagMap.set(target, next);
        else tagMap.delete(target);
        return { summary: `Tag \`${tag}\` removed.`, fields: { node: target, tags: next } };
      }
      if (action.id === "storage.clean") {
        const target = String(request.inputs.node || request.node);
        const cfg = nodeConfigs.get(target);
        if (cfg) {
          cfg.freeDiskGb = 420;
          cfg.problems = (cfg.problems ?? []).filter(p => p.kind !== "low-disk" && p.kind !== "disk-full");
        }
        activeAlerts = activeAlerts.filter(a => !(a.node === target && a.kind === "disk-full"));
        return { summary: `Cleaned ${request.inputs.kind} on ${target}.` };
      }
      if (action.id === "backup.now") {
        const targets = Array.isArray(request.inputs.nodes) ? request.inputs.nodes : [request.node];
        for (const target of targets) {
          const cfg = nodeConfigs.get(target);
          if (cfg) {
            cfg.backupState = "ok";
            cfg.backupWhen = "2026-12-04";
          }
        }
        activeAlerts = activeAlerts.filter(a => !(targets.includes(a.node) && a.kind === "backup-failed"));
        const job: Job = { id: `job-${++sequence}`, node: request.node, label: action.label, state: "running",
          log: targets.map(target => `Backup started on ${target}`) };
        jobs.push(job);
        return { summary: "Backup started.", job: job.id };
      }
      if (action.id === "update.run") {
        const cfg = nodeConfigs.get(request.node);
        if (cfg) {
          cfg.version = "0.9.10";
          cfg.problems = (cfg.problems ?? []).filter(p => p.kind !== "update-failed");
        }
        activeAlerts = activeAlerts.filter(a => !(a.node === request.node && a.kind === "update-failed"));
        const job: Job = { id: `job-${++sequence}`, node: request.node, label: action.label, state: "running", log: [`Updating ${request.node}`] };
        jobs.push(job);
        return { summary: "Update started.", job: job.id };
      }
      if (action.id === "server.stop") {
        const cfg = nodeConfigs.get(request.node);
        if (cfg) {
          cfg.usedGb = 24;
          cfg.serverUp = false;
          cfg.problems = (cfg.problems ?? []).filter(p => p.kind !== "memory-pressure");
        }
        activeAlerts = activeAlerts.filter(a => !(a.node === request.node && a.kind === "memory-pressure"));
        const job: Job = { id: `job-${++sequence}`, node: request.node, label: action.label, state: "running", log: [`Stopping server on ${request.node}`] };
        jobs.push(job);
        return { summary: "Server stopping.", job: job.id };
      }
      if (action.id === "fleet.run") {
        const tag = String(request.inputs.tag || "");
        const picked: readonly string[] = Array.isArray(request.inputs.nodes) ? request.inputs.nodes : [];
        const targets = tag
          ? nodes.filter(n => (tagMap.get(n.id) ?? []).includes(tag))
          : nodes.filter(n => picked.includes(n.id));
        const wrapped = String(request.inputs.action || "status");
        const job: Job = {
          id: `job-${++sequence}`, node: request.node, label: `${action.label}: ${wrapped}`,
          state: "running", log: targets.map(n => `${n.name}: ${wrapped} ok`),
        };
        jobs.push(job);
        return { summary: `${targets.length} of ${targets.length} nodes done.`, job: job.id };
      }
      return { summary: "Done." };
    },
    jobs: nodeId => jobs.filter(job => job.node === nodeId),
    cancel(id) { const job = jobs.find(item => item.id === id); if (job) job.state = "cancelled"; },
    async read(nodeId, action, args) {
      readCalls.push({ node: nodeId, action, args });
      const idx = nodes.findIndex(item => item.id === nodeId);
      if (idx < 0) throw new Error("unknown node");
      const node = nodes[idx];
      const cfg = nodeConfigs.get(nodeId) ?? {};
      if (cfg.delayPromise) await cfg.delayPromise;
      if (action === "alerts.list") return { alerts: activeAlerts };
      if (action === "metrics.history") {
        const points = args.period === "30d" ? 24 : args.period === "7d" ? 16 : 8;
        return { node: nodeId, period: args.period ?? "24h", series: makeSeries(idx + 1, points) };
      }
      if (action === "dashboard.summary") {
        const fleetTags = Object.fromEntries(Array.from(tagMap.entries()));
        const freeGb = cfg.freeDiskGb ?? (500 + (idx % 10) * 20);
        const totalDiskGb = cfg.totalDiskGb ?? 1000;
        const problems: RawProblem[] = [...(cfg.problems ?? [])];
        if (freeGb / totalDiskGb < 0.1 && !problems.some(p => p.kind === "low-disk" || p.kind === "disk-full")) {
          problems.push({ kind: "low-disk", freeGb });
        }
        return {
          nodeId,
          paired: cfg.paired ?? true,
          up: cfg.up ?? (node.state !== "offline"),
          version: cfg.version ?? "0.9.10",
          platform: cfg.platform ?? "Linux",
          airgapped: false,
          model: cfg.model === undefined ? "qwen3.8-27b-nvfp4-dflash2" : cfg.model,
          serverUp: cfg.serverUp ?? (node.state !== "offline"),
          sessions: cfg.sessions ?? (idx % 4),
          memory: { usedGb: cfg.usedGb ?? (72 + (idx % 20)), totalGb: cfg.totalGb ?? 128 },
          gpu: { name: cfg.gpuName === undefined ? "NVIDIA GB10" : cfg.gpuName, inUse: cfg.gpuInUse ?? ((idx % 4) > 0) },
          temperatureC: cfg.temperatureC === undefined ? (49 + (idx % 11)) : cfg.temperatureC,
          watts: cfg.watts === undefined ? (65 + (idx % 20)) : cfg.watts,
          disk: { freeGb, totalGb: totalDiskGb },
          lastBackup: { state: cfg.backupState ?? "ok", when: cfg.backupWhen === undefined ? "2026-12-04" : cfg.backupWhen, detail: "" },
          bridges: cfg.bridges ?? { signal: idx === 0, telegram: idx === 0, matrix: false },
          tags: tagMap.get(nodeId) ?? [],
          fleetTags: idx === 0 ? fleetTags : {},
          certDaysLeft: cfg.certDaysLeft ?? null,
          history: makeSeries(idx + 1, 8),
          problems,
        };
      }
      return base.read(base.primary, action, args);
    },
  };

  return { transport, calls, readCalls, jobs, tagMap };
}
