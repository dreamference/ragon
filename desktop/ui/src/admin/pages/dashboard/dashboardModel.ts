import { adminLocale } from "../../../i18n";
import { areas, type Area } from "../../english";
import type { Action, Inputs, NodeInfo } from "../../transport";
import { dashboardText as t } from "./dashboardText";

/** RQ-38.1: cards for small fleets (< 9), table with search and filters from 9 nodes; the admin may switch. */
export const TABLE_THRESHOLD = 9;
/** Section 2.2: the primary asks all nodes at once, with five seconds per node. */
export const NODE_TIMEOUT_MS = 5000;
export const VALID_TAG = /^[a-z0-9][a-z0-9-]{0,62}$/;

export const alertKinds = ["node-down", "disk-full", "memory-pressure", "backup-failed", "update-failed"] as const;
export type AlertKind = (typeof alertKinds)[number];
export type ProblemKind = AlertKind | "older-version" | "cert-expiring" | "unpaired" | "small-memory";

// Below this much memory (decimal GB; a 36 GB Mac reads 38.7) the model starts with a warning, not a refusal.
export const smallMemoryBelowGb = 36;
export const metricKinds = ["sessions", "speed", "memory", "temperature", "disk", "watts"] as const;
export type MetricKind = (typeof metricKinds)[number];
export const chartPeriods = ["24h", "7d", "30d"] as const;
export type ChartPeriod = (typeof chartPeriods)[number];

export interface MetricSample {
  ts: number;
  sessions: number | null;
  tokens_per_sec: number | null;
  mem_used_bytes: number | null;
  mem_total_bytes: number | null;
  temp_c: number | null;
  disk_used_bytes: number | null;
  disk_total_bytes: number | null;
  watts: number | null;
}

export interface RawProblem {
  kind: string;
  detail?: string;
  freeGb?: number;
  /** The mount the node measured, where it says. */
  volume?: string;
  daysLeft?: number;
}

export interface NodeCardData {
  id: string;
  name: string;
  role: "primary" | "member";
  accountWriterNotice?: string;
  state: NodeInfo["state"];
  status: "loading" | "slow" | "ready" | "offline" | "unpaired";
  up: boolean;
  paired: boolean;
  model: string | null;
  serverUp: boolean;
  sessions: number | null;
  sessionCapacity: number | null;
  memory: { usedGb: number; totalGb: number };
  gpu: { name: string | null; inUse: boolean | null };
  temperatureC: number | null;
  watts: number | null;
  version: string;
  platform: string;
  airgapped: boolean;
  disk: { freeGb: number; totalGb: number };
  lastBackup: { state: "ok" | "failed" | "none"; when: string | null; detail: string };
  bridges: { signal: boolean; telegram: boolean; discord: boolean; matrix: boolean };
  tags: string[];
  certDaysLeft: number | null;
  problems: RawProblem[];
}

export interface AlertRow {
  kind: AlertKind;
  node: string;
  message: string;
  detail: string;
}

export type DashboardInputs = Inputs | { nodes: string[] }
  | ({ action: string; inputs: Inputs } & ({ tag: string } | { nodes: string[] }));

export interface ProblemFix {
  actionId: string;
  targetNode: string;
  label: string;
  inputs: DashboardInputs;
}

export interface DashboardProblem {
  id: string;
  kind: ProblemKind;
  nodeId: string;
  nodeName: string;
  message: string;
  detail: string;
  area: Area;
  openLabel: string;
  fix?: ProblemFix;
}

export interface FleetFilter {
  search: string;
  state: "all" | "online" | "offline" | "problems";
  tag: string;
}

const finite = (value: unknown): number | null =>
  typeof value === "number" && Number.isFinite(value) ? value : null;
const nonNeg = (value: unknown, fallback = 0): number => {
  const n = finite(value);
  return n !== null && n >= 0 ? n : fallback;
};

export function defaultViewMode(nodeCount: number): "cards" | "table" {
  return nodeCount >= TABLE_THRESHOLD ? "table" : "cards";
}

export function placeholderCard(node: NodeInfo, primaryId: string): NodeCardData {
  const down = node.state === "offline";
  return {
    id: node.id,
    name: node.name,
    role: node.id === primaryId ? "primary" : "member",
    state: node.state,
    status: down ? "offline" : "loading",
    up: !down,
    paired: true,
    model: null,
    serverUp: false,
    sessions: 0,
    sessionCapacity: null,
    memory: { usedGb: 0, totalGb: 0 },
    gpu: { name: null, inUse: false },
    temperatureC: null,
    watts: null,
    version: "—",
    platform: "—",
    airgapped: false,
    disk: { freeGb: 0, totalGb: 0 },
    lastBackup: { state: "none", when: null, detail: "" },
    bridges: { signal: false, telegram: false, discord: false, matrix: false },
    tags: [],
    certDaysLeft: null,
    problems: down ? [{ kind: "node-down" }] : [],
  };
}

export function parseSample(raw: unknown): MetricSample | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return undefined;
  const item = raw as Record<string, unknown>;
  const ts = finite(item.ts);
  if (ts === null) return undefined;
  return {
    ts: Math.trunc(ts),
    sessions: finite(item.sessions),
    tokens_per_sec: finite(item.tokens_per_sec),
    mem_used_bytes: finite(item.mem_used_bytes),
    mem_total_bytes: finite(item.mem_total_bytes),
    temp_c: finite(item.temp_c),
    disk_used_bytes: finite(item.disk_used_bytes),
    disk_total_bytes: finite(item.disk_total_bytes),
    watts: finite(item.watts),
  };
}

export function parseHistoryAnswer(answer: unknown): MetricSample[] {
  const list = Array.isArray(answer) ? answer
    : answer && typeof answer === "object" ? (answer as { series?: unknown }).series : undefined;
  if (!Array.isArray(list)) throw new Error("metrics.history");
  const samples: MetricSample[] = [];
  for (const entry of list) {
    const parsed = parseSample(entry);
    if (!parsed) throw new Error("metrics.history");
    samples.push(parsed);
  }
  return samples;
}

export function parseAlertsAnswer(answer: unknown): AlertRow[] {
  const list = Array.isArray(answer) ? answer
    : answer && typeof answer === "object" ? (answer as { alerts?: unknown }).alerts : undefined;
  if (!Array.isArray(list)) throw new Error("alerts.list");
  return list.map(entry => {
    if (!entry || typeof entry !== "object") throw new Error("alerts.list");
    const row = entry as Record<string, unknown>;
    if (!(alertKinds as readonly string[]).includes(String(row.kind)) || typeof row.node !== "string") {
      throw new Error("alerts.list");
    }
    return {
      kind: row.kind as AlertKind,
      node: row.node,
      message: typeof row.message === "string" ? row.message : "",
      detail: typeof row.detail === "string" ? row.detail : "",
    };
  });
}

/** Validates a `dashboard.summary` answer (either `{ fields }` envelope or direct fields object) and strips unknown keys. */
export function parseSummaryAnswer(
  node: NodeInfo,
  primaryId: string,
  answer: unknown,
): { card: NodeCardData; history: MetricSample[]; fleetTags: Record<string, string[]> } {
  if (!answer || typeof answer !== "object" || Array.isArray(answer)) throw new Error("dashboard.summary");
  const outer = answer as Record<string, unknown>;
  const raw = (outer.fields && typeof outer.fields === "object" && !Array.isArray(outer.fields)
    ? outer.fields : outer) as Record<string, unknown>;
  if (typeof raw.version !== "string" || !raw.disk || typeof raw.disk !== "object") {
    throw new Error("dashboard.summary");
  }
  const disk = raw.disk as Record<string, unknown>;
  const mem = (raw.memory && typeof raw.memory === "object" ? raw.memory : {}) as Record<string, unknown>;
  const gpu = (raw.gpu && typeof raw.gpu === "object" ? raw.gpu : {}) as Record<string, unknown>;
  const backup = (raw.lastBackup && typeof raw.lastBackup === "object" ? raw.lastBackup : {}) as Record<string, unknown>;
  const bridges = (raw.bridges && typeof raw.bridges === "object" ? raw.bridges : {}) as Record<string, unknown>;
  const paired = raw.paired !== false;
  const up = node.state !== "offline" && raw.up !== false;
  const backupState = backup.state === "ok" || backup.state === "failed" ? backup.state : "none";
  const fleetTags: Record<string, string[]> = Object.create(null);
  if (node.id === primaryId && raw.fleetTags && typeof raw.fleetTags === "object" && !Array.isArray(raw.fleetTags)) {
    for (const [key, list] of Object.entries(raw.fleetTags as Record<string, unknown>)) {
      if (Array.isArray(list)) {
        fleetTags[key] = Array.from(new Set(list.filter((x): x is string => typeof x === "string" && x.length > 0))).sort();
      }
    }
  }
  const problems: RawProblem[] = Array.isArray(raw.problems)
    ? raw.problems
      .filter((p): p is Record<string, unknown> => !!p && typeof p === "object" && typeof (p as { kind?: unknown }).kind === "string")
      .map(p => ({
        kind: String(p.kind),
        detail: typeof p.detail === "string" ? p.detail : undefined,
        freeGb: finite(p.freeGb) ?? undefined,
        volume: typeof p.volume === "string" ? p.volume : undefined,
        daysLeft: finite(p.daysLeft) ?? undefined,
      }))
    : [];
  const history = Array.isArray(raw.history)
    ? raw.history.map(parseSample).filter((s): s is MetricSample => s !== undefined)
    : [];
  return {
    card: {
      id: node.id,
      name: node.name,
      accountWriterNotice: typeof raw.accountWriterNotice === "string" ? raw.accountWriterNotice : undefined,
      role: node.id === primaryId ? "primary" : "member",
      state: up ? "online" : "offline",
      status: !paired ? "unpaired" : up ? "ready" : "offline",
      up,
      paired,
      model: typeof raw.model === "string" && raw.model ? raw.model : null,
      serverUp: raw.serverUp === true,
      sessions: raw.sessions === null ? null : Math.trunc(nonNeg(raw.sessions)),
      sessionCapacity: finite(raw.sessionCapacity),
      memory: { usedGb: Math.round(nonNeg(mem.usedGb) * 10) / 10, totalGb: Math.round(nonNeg(mem.totalGb) * 10) / 10 },
      gpu: { name: typeof gpu.name === "string" && gpu.name ? gpu.name : null, inUse: gpu.inUse === null ? null : gpu.inUse === true },
      temperatureC: finite(raw.temperatureC),
      watts: finite(raw.watts),
      version: raw.version,
      platform: typeof raw.platform === "string" ? raw.platform : "Linux",
      airgapped: raw.airgapped === true,
      disk: { freeGb: Math.round(nonNeg(disk.freeGb)), totalGb: Math.round(nonNeg(disk.totalGb)) },
      lastBackup: {
        state: backupState,
        when: typeof backup.when === "string" ? backup.when : null,
        detail: typeof backup.detail === "string" ? backup.detail : "",
      },
      bridges: {
        signal: bridges.signal === true,
        telegram: bridges.telegram === true,
        discord: bridges.discord === true,
        matrix: bridges.matrix === true,
      },
      tags: [],
      certDaysLeft: finite(raw.certDaysLeft),
      problems,
    },
    history,
    fleetTags,
  };
}

export function formatBridges(bridges: NodeCardData["bridges"]): string {
  const active = [
    bridges.signal ? "Signal" : "",
    bridges.telegram ? "Telegram" : "",
    bridges.discord ? "Discord" : "",
    bridges.matrix ? "Matrix" : "",
  ].filter(Boolean);
  return active.length ? active.join(", ") : t.bridgesOff;
}

function parseVersionTuple(version: string): number[] | null {
  const m = /^(\d+)\.(\d+)\.(\d+)/.exec(version.trim());
  return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
}

function newestVersion(cards: NodeCardData[]): string | null {
  let best: { text: string; tuple: number[] } | null = null;
  for (const card of cards) {
    const tuple = parseVersionTuple(card.version);
    if (!tuple) continue;
    if (!best || tuple[0] > best.tuple[0] || (tuple[0] === best.tuple[0] && tuple[1] > best.tuple[1])
      || (tuple[0] === best.tuple[0] && tuple[1] === best.tuple[1] && tuple[2] > best.tuple[2])) {
      best = { text: card.version, tuple };
    }
  }
  return best?.text ?? null;
}

const problemOrder: ProblemKind[] = [
  "node-down", "disk-full", "memory-pressure", "backup-failed",
  "update-failed", "cert-expiring", "older-version", "unpaired", "small-memory",
];

function areaForKind(kind: ProblemKind): Area {
  switch (kind) {
    case "node-down":
    case "unpaired": return "nodes";
    case "disk-full": return "storage";
    case "memory-pressure":
    case "small-memory": return "server";
    case "backup-failed": return "backups";
    case "update-failed":
    case "older-version": return "updates";
    case "cert-expiring": return "remote";
  }
}

function fixForProblem(kind: ProblemKind, nodeId: string, catalogue: Action[]): ProblemFix | undefined {
  const has = (id: string) => catalogue.some(entry => entry.id === id);
  if (kind === "disk-full" && has("storage.clean")) {
    return { actionId: "storage.clean", targetNode: nodeId, label: t.fixLabels["disk-full"], inputs: { node: nodeId, kind: "caches" } };
  }
  if (kind === "memory-pressure" && has("server.stop")) {
    return { actionId: "server.stop", targetNode: nodeId, label: t.fixLabels["memory-pressure"], inputs: {} };
  }
  if (kind === "backup-failed" && has("backup.now")) {
    return { actionId: "backup.now", targetNode: nodeId, label: t.fixLabels["backup-failed"], inputs: { nodes: [nodeId] } };
  }
  if ((kind === "update-failed" || kind === "older-version") && has("update.run")) {
    return { actionId: "update.run", targetNode: nodeId, label: t.fixLabels[kind], inputs: {} };
  }
  return undefined;
}

/** Builds the ordered, deduplicated top problem list (RQ-11.2, RQ-20.1, section 2.2). */
export function buildProblems(
  cards: NodeCardData[],
  alerts: AlertRow[],
  catalogueFor: (nodeId: string) => Action[],
): DashboardProblem[] {
  const byKey = new Map<string, DashboardProblem>();
  const cardById = new Map(cards.map(card => [card.id, card]));
  const put = (kind: ProblemKind, nodeId: string, nodeName: string, message: string, detail = "") => {
    const key = `${kind}:${nodeId}`;
    if (byKey.has(key)) return;
    const area = areaForKind(kind);
    const fix = upForFix(kind, cardById.get(nodeId)) ? fixForProblem(kind, nodeId, catalogueFor(nodeId)) : undefined;
    byKey.set(key, {
      id: key, kind, nodeId, nodeName, message, detail,
      area, openLabel: t.openArea(areas[area]), fix,
    });
  };
  for (const alert of alerts) {
    const card = cardById.get(alert.node);
    const name = card?.name ?? alert.node;
    // The node's own sentence is English; another language shows the same problem in its own words.
    const msg = adminLocale() !== "en" && Object.hasOwn(t.problemText, alert.kind)
      ? t.problemText[alert.kind](name) : alert.message || t.problemText[alert.kind](name);
    put(alert.kind, alert.node, name, msg, alert.detail);
  }
  const newest = newestVersion(cards);
  for (const card of cards) {
    if (!card.paired) {
      put("unpaired", card.id, card.name, t.problemText.unpaired(card.name), t.unpairedCommand(card.name));
      continue;
    }
    if (!card.up || card.state === "offline") {
      put("node-down", card.id, card.name, t.problemText["node-down"](card.name));
    }
    for (const raw of card.problems) {
      const normalized = raw.kind === "low-disk" ? "disk-full" : raw.kind;
      if ((alertKinds as readonly string[]).includes(normalized)) {
        const kind = normalized as AlertKind;
        const msg = kind === "disk-full"
          ? t.problemText["disk-full"](raw.volume ? `${card.name} (${raw.volume})` : card.name, raw.freeGb ?? (card.disk.totalGb > 0 ? card.disk.freeGb : undefined))
          : t.problemText[kind](card.name);
        put(kind, card.id, card.name, msg, raw.detail ?? "");
      }
    }
    if (card.memory.totalGb > 0 && card.memory.totalGb < smallMemoryBelowGb) {
      put("small-memory", card.id, card.name, t.problemText["small-memory"](card.name, card.memory.totalGb));
    }
    if (card.lastBackup.state === "failed") {
      put("backup-failed", card.id, card.name, t.problemText["backup-failed"](card.name), card.lastBackup.detail);
    }
    if (card.certDaysLeft !== null && card.certDaysLeft <= 14) {
      put("cert-expiring", card.id, card.name, t.problemText["cert-expiring"](card.name, Math.max(0, Math.round(card.certDaysLeft))));
    }
    if (newest && parseVersionTuple(card.version) && card.version !== newest) {
      put("older-version", card.id, card.name, t.problemText["older-version"](card.name, card.version, newest));
    }
  }
  return Array.from(byKey.values()).sort((a, b) =>
    problemOrder.indexOf(a.kind) - problemOrder.indexOf(b.kind) || a.nodeName.localeCompare(b.nodeName));
}

function upForFix(kind: ProblemKind, card?: NodeCardData): boolean {
  if (kind === "node-down" || kind === "unpaired") return false;
  return !card || (card.up && card.paired);
}

export function allTags(cards: NodeCardData[]): string[] {
  const set = new Set<string>();
  for (const card of cards) for (const tag of card.tags) set.add(tag);
  return Array.from(set).sort();
}

export function filterNodes(cards: NodeCardData[], problems: DashboardProblem[], filter: FleetFilter): NodeCardData[] {
  const needle = filter.search.trim().toLowerCase();
  const problemNodes = new Set(problems.map(p => p.nodeId));
  return cards.filter(card => {
    if (filter.state === "online" && !card.up) return false;
    if (filter.state === "offline" && card.up) return false;
    if (filter.state === "problems" && !problemNodes.has(card.id)) return false;
    if (filter.tag && !card.tags.includes(filter.tag)) return false;
    if (!needle) return true;
    const hay = [card.name, card.id, card.model ?? "", card.version, card.platform, ...card.tags]
      .join(" ").toLowerCase();
    return hay.includes(needle);
  });
}

export function sampleMetricValue(sample: MetricSample, kind: MetricKind): number | null {
  switch (kind) {
    case "sessions": return sample.sessions;
    case "speed": return sample.tokens_per_sec;
    case "memory":
      return sample.mem_used_bytes !== null && sample.mem_total_bytes && sample.mem_total_bytes > 0
        ? Math.round((sample.mem_used_bytes / sample.mem_total_bytes) * 1000) / 10
        : sample.mem_used_bytes !== null ? Math.round(sample.mem_used_bytes / 1e9) : null;
    case "temperature": return sample.temp_c;
    case "disk":
      return sample.disk_used_bytes !== null && sample.disk_total_bytes && sample.disk_total_bytes > 0
        ? Math.round((sample.disk_used_bytes / sample.disk_total_bytes) * 1000) / 10
        : sample.disk_used_bytes !== null ? Math.round(sample.disk_used_bytes / 1e9) : null;
    case "watts": return sample.watts;
  }
}

export function nodeChartPoints(samples: MetricSample[], kind: MetricKind): number[] {
  return samples.map(sample => sampleMetricValue(sample, kind)).filter((v): v is number => v !== null);
}

/** Aggregates per-node series into one fleet-wide chart (sum for sessions/speed/watts, mean for %/temp). */
export function fleetChartPoints(byNode: Record<string, MetricSample[]>, kind: MetricKind): number[] {
  const buckets = new Map<number, number[]>();
  for (const samples of Object.values(byNode)) {
    for (const sample of samples) {
      const value = sampleMetricValue(sample, kind);
      if (value === null) continue;
      const bucket = Math.trunc(sample.ts / 300) * 300;
      const list = buckets.get(bucket);
      if (list) list.push(value);
      else buckets.set(bucket, [value]);
    }
  }
  const sumKind = kind === "sessions" || kind === "speed" || kind === "watts";
  return Array.from(buckets.entries())
    .sort((a, b) => a[0] - b[0])
    .map(([, values]) => {
      const total = values.reduce((acc, v) => acc + v, 0);
      const result = sumKind ? total : total / values.length;
      return Math.round(result * 10) / 10;
    });
}
