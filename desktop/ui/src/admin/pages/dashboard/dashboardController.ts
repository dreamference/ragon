import { submit } from "../../ActionForm";
import { en } from "../../english";
import { inputRisk, needsStepUp, type Action, type AdminTransport, type Inputs, type NodeInfo, type Request } from "../../transport";
import {
  allTags, buildProblems, defaultViewMode, filterNodes, NODE_TIMEOUT_MS,
  parseAlertsAnswer, parseHistoryAnswer, parseSummaryAnswer, placeholderCard,
  type AlertRow, type ChartPeriod, type DashboardProblem, type FleetFilter,
  type MetricKind, type MetricSample, type NodeCardData,
} from "./dashboardModel";

export interface PendingConfirmation {
  action: Action;
  request: Request;
  node: NodeInfo;
  stepUp?: boolean;
}

export interface DashboardSnapshot {
  cards: NodeCardData[];
  series: Record<string, MetricSample[]>;
  alerts: AlertRow[];
  problems: DashboardProblem[];
  tags: string[];
  filtered: NodeCardData[];
  view: "cards" | "table";
  viewOverride?: "cards" | "table";
  filter: FleetFilter;
  metric: MetricKind;
  period: ChartPeriod;
  selectedNodes: string[];
  fleetAction: string;
  pending?: PendingConfirmation;
  once?: Record<string, string>;
  message: string;
  busy: boolean;
  loadedOnce: boolean;
}

const VALID_TAG = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;

export class DashboardController {
  private cardsMap = new Map<string, NodeCardData>();
  private fleetTags: Record<string, string[]> = {};
  private series: Record<string, MetricSample[]> = {};
  private alerts: AlertRow[] = [];
  private viewOverride?: "cards" | "table";
  private filter: FleetFilter = { search: "", state: "all", tag: "" };
  private metric: MetricKind = "sessions";
  private period: ChartPeriod = "24h";
  private selectedNodes: string[] = [];
  private fleetAction = "status";
  private pending?: PendingConfirmation;
  private once?: Record<string, string>;
  private message = "";
  private busy = false;
  private loadedOnce = false;
  private loadingPromise: Promise<void> | null = null;
  private listeners = new Set<() => void>();
  private cachedSnapshot: DashboardSnapshot;

  constructor(public readonly transport: AdminTransport, private timeoutMs = NODE_TIMEOUT_MS) {
    for (const node of transport.nodes) {
      this.cardsMap.set(node.id, placeholderCard(node, transport.primary));
    }
    this.cachedSnapshot = this.computeSnapshot();
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  snapshot = (): DashboardSnapshot => this.cachedSnapshot;

  private emit() {
    this.cachedSnapshot = this.computeSnapshot();
    for (const listener of this.listeners) listener();
  }

  private computeSnapshot(): DashboardSnapshot {
    const cards = this.transport.nodes.map(node => {
      const card = this.cardsMap.get(node.id) ?? placeholderCard(node, this.transport.primary);
      const inherited = this.fleetTags[node.id];
      const mergedTags = inherited?.length
        ? Array.from(new Set([...card.tags, ...inherited])).sort()
        : card.tags;
      return mergedTags === card.tags ? card : { ...card, tags: mergedTags };
    });
    const problems = buildProblems(cards, this.alerts, nodeId => this.transport.catalogue(nodeId));
    const tags = allTags(cards);
    const activeFilter = this.filter.tag && !tags.includes(this.filter.tag)
      ? { ...this.filter, tag: "" } : this.filter;
    const filtered = filterNodes(cards, problems, activeFilter);
    const view = this.viewOverride ?? defaultViewMode(cards.length);
    return {
      cards, series: this.series, alerts: this.alerts, problems, tags, filtered,
      view, viewOverride: this.viewOverride, filter: activeFilter,
      metric: this.metric, period: this.period,
      selectedNodes: this.selectedNodes, fleetAction: this.fleetAction,
      pending: this.pending, once: this.once, message: this.message,
      busy: this.busy, loadedOnce: this.loadedOnce,
    };
  }

  ensureLoaded(timeoutMs = this.timeoutMs): Promise<void> {
    if (this.loadedOnce) return Promise.resolve();
    if (this.loadingPromise) return this.loadingPromise;
    return this.load(timeoutMs);
  }

  /** Queries `alerts.list`, `dashboard.summary` and `metrics.history` across all nodes at once (5s per node). */
  async load(timeoutMs = this.timeoutMs): Promise<void> {
    this.timeoutMs = timeoutMs;
    const runLoad = async () => {
      const alertsTask = this.transport.read(this.transport.primary, "alerts.list", {})
        .then(raw => { this.alerts = parseAlertsAnswer(raw); this.emit(); })
        .catch(() => {});

      const nodeTasks = this.transport.nodes.map(node => this.loadOneNode(node, timeoutMs));
      await Promise.all([alertsTask, ...nodeTasks]);
      this.loadedOnce = true;
      this.emit();
    };
    const active = runLoad().finally(() => {
      if (this.loadingPromise === active) this.loadingPromise = null;
    });
    this.loadingPromise = active;
    return active;
  }

  private loadOneNode(node: NodeInfo, timeoutMs: number): Promise<void> {
    if (node.state === "offline") {
      this.cardsMap.set(node.id, placeholderCard(node, this.transport.primary));
      return Promise.resolve();
    }
    let settled = false;
    const summaryPromise = this.transport.read(node.id, "dashboard.summary", {})
      .then(answer => {
        settled = true;
        const parsed = parseSummaryAnswer(node, this.transport.primary, answer);
        this.cardsMap.set(node.id, parsed.card);
        if (Object.keys(parsed.fleetTags).length > 0) {
          this.fleetTags = { ...this.fleetTags, ...parsed.fleetTags };
        }
        if (parsed.history.length > 0 && !this.series[node.id]?.length) {
          this.series = { ...this.series, [node.id]: parsed.history };
        }
        this.emit();
      })
      .catch(() => {
        settled = true;
        const offlineCard = { ...placeholderCard(node, this.transport.primary), status: "offline" as const, up: false, state: "offline" as const };
        this.cardsMap.set(node.id, offlineCard);
        this.emit();
      });

    const historyPromise = this.transport.read(node.id, "metrics.history", { node: node.id, period: this.period })
      .then(answer => {
        const samples = parseHistoryAnswer(answer);
        this.series = { ...this.series, [node.id]: samples };
        this.emit();
      })
      .catch(() => {});

    const timeoutPromise = new Promise<void>(resolve => {
      const timer = setTimeout(() => {
        if (!settled) {
          const current = this.cardsMap.get(node.id) ?? placeholderCard(node, this.transport.primary);
          if (current.status === "loading") {
            this.cardsMap.set(node.id, { ...current, status: "slow" });
            this.emit();
          }
        }
        resolve();
      }, timeoutMs);
      (timer as unknown as { unref?: () => void }).unref?.();
      void Promise.allSettled([summaryPromise, historyPromise]).then(() => {
        clearTimeout(timer);
        resolve();
      });
    });

    return timeoutPromise;
  }

  setViewMode(mode: "cards" | "table") {
    this.viewOverride = mode;
    this.emit();
  }

  setSearch(search: string) {
    this.filter = { ...this.filter, search };
    this.emit();
  }

  setStateFilter(state: FleetFilter["state"]) {
    this.filter = { ...this.filter, state };
    this.emit();
  }

  setTagFilter(tag: string) {
    this.filter = { ...this.filter, tag };
    this.emit();
  }

  setMetric(metric: MetricKind) {
    this.metric = metric;
    this.emit();
  }

  async setPeriod(period: ChartPeriod): Promise<void> {
    this.period = period;
    this.emit();
    await Promise.all(this.transport.nodes
      .filter(node => node.state !== "offline")
      .map(node => this.transport.read(node.id, "metrics.history", { node: node.id, period })
        .then(raw => { this.series = { ...this.series, [node.id]: parseHistoryAnswer(raw) }; })
        .catch(() => {})));
    this.emit();
  }

  toggleSelectNode(nodeId: string) {
    this.selectedNodes = this.selectedNodes.includes(nodeId)
      ? this.selectedNodes.filter(id => id !== nodeId)
      : [...this.selectedNodes, nodeId];
    this.emit();
  }

  setFleetAction(actionId: string) {
    this.fleetAction = actionId;
    this.emit();
  }

  closeOnce() {
    this.once = undefined;
    this.emit();
  }

  cancelPending() {
    this.pending = undefined;
    this.emit();
  }

  private stageConfirmation(targetNodeId: string, actionId: string, inputs: Inputs): boolean {
    const node = this.transport.nodes.find(item => item.id === targetNodeId);
    const action = this.transport.catalogue(targetNodeId).find(item => item.id === actionId);
    if (!node || !action) {
      this.message = en.failed;
      this.emit();
      return false;
    }
    this.pending = { action, node, request: { node: targetNodeId, action: actionId, inputs }, stepUp: false };
    this.emit();
    return true;
  }

  /** Opens the normal confirm dialog for a problem's fixing action (section 2.2: nothing changes state without it). */
  requestFix(problemId: string): boolean {
    const problem = this.cachedSnapshot.problems.find(item => item.id === problemId);
    if (!problem?.fix) return false;
    return this.stageConfirmation(problem.fix.targetNode, problem.fix.actionId, problem.fix.inputs);
  }

  requestTagSet(nodeId: string, rawTag: string): boolean {
    const tag = rawTag.trim();
    if (!VALID_TAG.test(tag)) {
      this.message = en.failed;
      this.emit();
      return false;
    }
    return this.stageConfirmation(this.transport.primary, "fleet.tag.set", { node: nodeId, tag });
  }

  requestTagRemove(nodeId: string, tag: string): boolean {
    return this.stageConfirmation(this.transport.primary, "fleet.tag.remove", { node: nodeId, tag });
  }

  requestFleetRun(scope: { tag?: string; nodes?: string[] }): boolean {
    const inputs: Inputs = { action: this.fleetAction };
    if (scope.tag) inputs.tag = scope.tag;
    else if (scope.nodes?.length) inputs.nodes = scope.nodes.join(",");
    else return false;
    return this.stageConfirmation(this.transport.primary, "fleet.run", inputs);
  }

  async confirmPending(proof = "", openJob?: (id: string) => void): Promise<void> {
    const current = this.pending;
    if (!current) return;
    const needsProof = current.stepUp === true || inputRisk(current.action, current.request.inputs) === "danger";
    const sentProof = needsProof ? proof : undefined;
    this.pending = undefined;
    this.busy = true;
    this.emit();
    try {
      const answer = await submit(this.transport, current.request, sentProof);
      if (needsStepUp(answer)) {
        if (sentProof !== undefined) throw new Error(en.failed);
        this.pending = { ...current, stepUp: true };
        this.busy = false;
        this.emit();
        return;
      }
      this.message = answer.summary;
      this.once = answer.once;
      if (answer.job) openJob?.(answer.job);
      if (current.request.action === "fleet.tag.set" || current.request.action === "fleet.tag.remove") {
        const targetId = String(current.request.inputs.node ?? "");
        const updatedTags = Array.isArray(answer.fields?.tags)
          ? (answer.fields.tags as unknown[]).filter((x): x is string => typeof x === "string")
          : undefined;
        if (targetId && updatedTags) {
          this.fleetTags = { ...this.fleetTags, [targetId]: updatedTags };
          const existing = this.cardsMap.get(targetId);
          if (existing) this.cardsMap.set(targetId, { ...existing, tags: updatedTags });
        }
      }
      await this.load(this.timeoutMs);
    } catch {
      this.message = en.failed;
    } finally {
      this.busy = false;
      this.emit();
    }
  }
}

const controllers = new WeakMap<AdminTransport, DashboardController>();

export function dashboardFor(transport: AdminTransport, timeoutMs = NODE_TIMEOUT_MS): DashboardController {
  let controller = controllers.get(transport);
  if (!controller) {
    controller = new DashboardController(transport, timeoutMs);
    controllers.set(transport, controller);
  }
  return controller;
}
