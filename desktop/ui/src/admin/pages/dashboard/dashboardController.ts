import type { CheckState } from "../../CheckStatus";
import { submit } from "../../ActionForm";
import { en } from "../../english";
import { nextSort, type SortState } from "../../TableToolbar";
import { inputRisk, madeForPrimary, needsStepUp, primaryNow, type Action, type AdminTransport, type Inputs, type NodeInfo, type Request } from "../../transport";

export type DashboardSortColumn =
  | "name"
  | "state"
  | "model"
  | "sessions"
  | "memory"
  | "temperature"
  | "version"
  | "backup";

export const DASHBOARD_PAGE_SIZE = 50;
import {
  allTags, buildProblems, chartPeriods, defaultViewMode, filterNodes, NODE_TIMEOUT_MS, VALID_TAG,
  parseAlertsAnswer, parseHistoryAnswer, parseSummaryAnswer, placeholderCard,
  type AlertRow, type ChartPeriod, type DashboardInputs, type DashboardProblem, type FleetFilter,
  type MetricKind, type MetricSample, type NodeCardData,
} from "./dashboardModel";

export interface PendingConfirmation {
  action: Action;
  request: Request;
  node: NodeInfo;
  stepUp?: boolean;
  viewEpoch?: number;
  viewNodeId?: string;
}

export interface DashboardActionStatus {
  requestId: number;
  viewEpoch: number;
  viewNodeId: string;
  targetNodeId: string;
  kind: "ok" | "error";
  text: string;
}

interface ScopedNodeSeries {
  period: ChartPeriod;
  samples: MetricSample[];
}

export interface DashboardSnapshot {
  cards: NodeCardData[];
  series: Record<string, MetricSample[]>;
  seriesPeriod: ChartPeriod;
  seriesByPeriod: Partial<Record<ChartPeriod, Record<string, MetricSample[]>>>;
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
  status?: DashboardActionStatus;
  message: string;
  busy: boolean;
  loadedOnce: boolean;
  sort?: SortState<DashboardSortColumn>;
  page?: number;
  pageSize?: number;
  fleetCheck: CheckState;
}

function isChartPeriod(value: unknown): value is ChartPeriod {
  return (chartPeriods as readonly unknown[]).includes(value);
}

export function matchesHistoryPeriod(answer: unknown, expectedPeriod: ChartPeriod): boolean {
  if (!isChartPeriod(expectedPeriod)) return false;
  if (!answer || typeof answer !== "object" || Array.isArray(answer)) return false;
  if (!Object.prototype.hasOwnProperty.call(answer, "period")) return false;
  const rawPeriod = (answer as { period?: unknown }).period;
  return isChartPeriod(rawPeriod) && rawPeriod === expectedPeriod;
}

export class DashboardController {
  private cardsMap = new Map<string, NodeCardData>();
  private fleetTags: Record<string, string[]> = Object.create(null);
  private loadVersion = 0;
  private historyVersion = 0;
  private viewEpoch = 0;
  private viewNodeId: string;
  private activeLoadNodeId: string;
  private nextRequestId = 0;
  private activeRequestId = 0;
  private nodeSeries: Record<string, ScopedNodeSeries> = Object.create(null);
  private alerts: AlertRow[] = [];
  private viewOverride?: "cards" | "table";
  private filter: FleetFilter = { search: "", state: "all", tag: "" };
  private metric: MetricKind = "sessions";
  private period: ChartPeriod = "24h";
  private selectedNodes: string[] = [];
  private fleetAction = "status";
  private sort?: SortState<DashboardSortColumn>;
  private page = 1;
  private pageSize = DASHBOARD_PAGE_SIZE;
  private pending?: PendingConfirmation;
  private once?: Record<string, string>;
  private status?: DashboardActionStatus;
  private busy = false;
  private loadedOnce = false;
  private fleetCheck: CheckState = { phase: "pending" };
  private fleetReads = new Map<string, CheckState["phase"]>();
  private loadingPromise: Promise<void> | null = null;
  private listeners = new Set<() => void>();
  private cachedSnapshot: DashboardSnapshot;

  constructor(public readonly transport: AdminTransport, private timeoutMs = NODE_TIMEOUT_MS) {
    this.viewNodeId = transport.primary;
    this.activeLoadNodeId = transport.primary;
    for (const node of transport.nodes) {
      this.cardsMap.set(node.id, placeholderCard(node, primaryNow(transport)));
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
      const card = this.cardsMap.get(node.id) ?? placeholderCard(node, primaryNow(this.transport));
      return { ...card, tags: this.fleetTags[node.id] ?? [] };
    });
    const problems = buildProblems(cards, this.alerts, nodeId => this.transport.catalogue(nodeId));
    const tags = allTags(cards);
    const activeFilter = this.filter.tag && !tags.includes(this.filter.tag)
      ? { ...this.filter, tag: "" } : this.filter;
    const filtered = filterNodes(cards, problems, activeFilter);
    const view = this.viewOverride ?? defaultViewMode(cards.length);
    const status = this.status
      && this.status.viewEpoch === this.viewEpoch
      && this.status.viewNodeId === this.viewNodeId
      ? this.status
      : undefined;
    const series: Record<string, MetricSample[]> = {};
    for (const [nodeId, entry] of Object.entries(this.nodeSeries)) {
      if (entry.period === this.period) {
        series[nodeId] = entry.samples;
      }
    }
    const seriesByPeriod: Partial<Record<ChartPeriod, Record<string, MetricSample[]>>> = {
      [this.period]: series,
    };
    return {
      cards, series, seriesPeriod: this.period, seriesByPeriod,
      alerts: this.alerts, problems, tags, filtered,
      view, viewOverride: this.viewOverride, filter: activeFilter,
      metric: this.metric, period: this.period,
      selectedNodes: this.selectedNodes, fleetAction: this.fleetAction,
      pending: this.pending, once: this.once, status, message: status?.text ?? "",
      busy: this.busy, loadedOnce: this.loadedOnce, fleetCheck: this.fleetCheck,
      sort: this.sort, page: this.page, pageSize: this.pageSize,
    };
  }

  private hasSeriesForPeriod(nodeId: string, period: ChartPeriod): boolean {
    const existing = this.nodeSeries[nodeId];
    return existing?.period === period && existing.samples.length > 0;
  }

  private writeNodeSeries(nodeId: string, period: ChartPeriod, samples: MetricSample[]) {
    const next: Record<string, ScopedNodeSeries> = Object.create(null);
    Object.assign(next, this.nodeSeries);
    next[nodeId] = { period, samples };
    this.nodeSeries = next;
  }

  private hasTransientViewState(): boolean {
    return this.pending !== undefined
      || this.once !== undefined
      || this.status !== undefined
      || this.busy;
  }

  private advanceView(nextNodeId = this.viewNodeId, notify = true) {
    const dirty = this.hasTransientViewState() || nextNodeId !== this.viewNodeId;
    this.viewNodeId = nextNodeId;
    this.viewEpoch += 1;
    this.pending = undefined;
    this.once = undefined;
    this.status = undefined;
    this.busy = false;
    if (dirty) {
      this.cachedSnapshot = this.computeSnapshot();
      if (notify) {
        for (const listener of this.listeners) listener();
      }
    }
  }

  currentViewEpoch(): number {
    return this.viewEpoch;
  }

  /** Binds the rendered Dashboard view to `nodeId`; switching nodes clears prior view action state without firing listeners mid-render. */
  selectViewNode(nodeId: string) {
    if (nodeId === this.viewNodeId) return;
    this.advanceView(nodeId, false);
  }

  /** Consumes transient action status and pending dialog state when a mounted Dashboard view unmounts. */
  leaveView(epoch = this.viewEpoch) {
    if (epoch !== this.viewEpoch) return;
    this.advanceView(this.viewNodeId, true);
  }

  ensureLoaded(timeoutMs = this.timeoutMs): Promise<void> {
    if (this.loadingPromise) {
      if (this.hasTransientViewState() || this.viewNodeId !== this.activeLoadNodeId) {
        this.activeLoadNodeId = this.viewNodeId;
        this.advanceView(this.viewNodeId, true);
      }
      return this.loadingPromise;
    }
    this.activeLoadNodeId = this.viewNodeId;
    this.advanceView(this.viewNodeId, true);
    return this.runRefresh(timeoutMs);
  }

  /** Queries `alerts.list`, `dashboard.summary` and `metrics.history` across all nodes at once (5s per node). */
  load(timeoutMs = this.timeoutMs): Promise<void> {
    this.activeLoadNodeId = this.viewNodeId;
    this.advanceView(this.viewNodeId, true);
    return this.runRefresh(timeoutMs);
  }

  private runRefresh(timeoutMs = this.timeoutMs): Promise<void> {
    this.timeoutMs = timeoutMs;
    const version = ++this.loadVersion;
    const historyVersion = ++this.historyVersion;
    const requestedPeriod = this.period;
    this.fleetCheck = { ...this.fleetCheck, phase: "pending" };
    this.fleetReads = new Map([["alerts", "pending"]]);
    for (const node of this.transport.nodes) {
      if (node.state !== "offline") this.fleetReads.set(`node:${node.id}`, "pending");
    }
    this.emit();
    const runLoad = async () => {
      const alertsTask = this.loadAlerts(timeoutMs, version);
      const nodeTasks = this.transport.nodes.map(node =>
        this.loadOneNode(node, timeoutMs, version, historyVersion, requestedPeriod));
      await Promise.all([alertsTask, ...nodeTasks]);
      if (version !== this.loadVersion) return;
      this.loadedOnce = true;
      this.emit();
    };
    const active = runLoad().finally(() => {
      if (this.loadingPromise === active) this.loadingPromise = null;
    });
    this.loadingPromise = active;
    return active;
  }

  private finishFleetRead(id: string, version: number, phase: "complete" | "failed") {
    if (version !== this.loadVersion) return;
    this.fleetReads.set(id, phase);
    const phases = [...this.fleetReads.values()];
    if (phases.includes("pending")) return;
    this.fleetCheck = phases.includes("failed")
      ? { ...this.fleetCheck, phase: "failed" }
      : { phase: "complete", lastSuccess: Date.now() };
  }

  private loadAlerts(timeoutMs: number, version: number): Promise<void> {
    return new Promise<void>(resolve => {
      const finish = (phase: "complete" | "failed") => {
        if (version !== this.loadVersion) return;
        this.finishFleetRead("alerts", version, phase);
        this.emit();
      };
      const timer = setTimeout(() => { finish("failed"); resolve(); }, timeoutMs);
      (timer as unknown as { unref?: () => void }).unref?.();
      void this.transport.read(this.transport.primary, "alerts.list", {})
        .then(raw => {
          if (version !== this.loadVersion) return;
          this.alerts = parseAlertsAnswer(raw);
          finish("complete");
        })
        .catch(() => finish("failed"))
        .finally(() => { clearTimeout(timer); resolve(); });
    });
  }

  private loadOneNode(
    node: NodeInfo,
    timeoutMs: number,
    version: number,
    historyVersion: number,
    requestedPeriod: ChartPeriod,
  ): Promise<void> {
    if (node.state === "offline") {
      this.cardsMap.set(node.id, placeholderCard(node, primaryNow(this.transport)));
      return Promise.resolve();
    }
    let settled = false;
    const summaryPromise = this.transport.read(node.id, "dashboard.summary", {})
      .then(answer => {
        if (version !== this.loadVersion) return;
        settled = true;
        const primary = primaryNow(this.transport);
        const parsed = parseSummaryAnswer(node, primary, answer);
        this.cardsMap.set(node.id, parsed.card);
        this.finishFleetRead(`node:${node.id}`, version, "complete");
        if (node.id === primary) this.fleetTags = parsed.fleetTags;
        if (
          parsed.history.length > 0
          && historyVersion === this.historyVersion
          && requestedPeriod === this.period
          && requestedPeriod === "24h"
          && !this.hasSeriesForPeriod(node.id, "24h")
        ) {
          this.writeNodeSeries(node.id, "24h", parsed.history);
        }
        this.emit();
      })
      .catch(() => {
        if (version !== this.loadVersion) return;
        settled = true;
        const offlineCard = { ...placeholderCard(node, primaryNow(this.transport)), status: "offline" as const, up: false, state: "offline" as const };
        this.cardsMap.set(node.id, offlineCard);
        this.finishFleetRead(`node:${node.id}`, version, "failed");
        this.emit();
      });

    const historyPromise = this.transport.read(node.id, "metrics.history", { node: node.id, period: requestedPeriod })
      .then(answer => {
        if (
          version !== this.loadVersion
          || historyVersion !== this.historyVersion
          || requestedPeriod !== this.period
          || !matchesHistoryPeriod(answer, requestedPeriod)
        ) {
          return;
        }
        const samples = parseHistoryAnswer(answer);
        this.writeNodeSeries(node.id, requestedPeriod, samples);
        this.emit();
      })
      .catch(() => {});

    const timeoutPromise = new Promise<void>(resolve => {
      const timer = setTimeout(() => {
        if (!settled && version === this.loadVersion) {
          this.finishFleetRead(`node:${node.id}`, version, "failed");
          const current = this.cardsMap.get(node.id) ?? placeholderCard(node, primaryNow(this.transport));
          if (current.status !== "slow") {
            this.cardsMap.set(node.id, { ...current, status: "slow" });
          }
          this.emit();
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
    this.page = 1;
    this.emit();
  }

  setStateFilter(state: FleetFilter["state"]) {
    this.filter = { ...this.filter, state };
    this.page = 1;
    this.emit();
  }

  setTagFilter(tag: string) {
    this.filter = { ...this.filter, tag };
    this.page = 1;
    this.emit();
  }

  clearFilters() {
    this.filter = { search: "", state: "all", tag: "" };
    this.page = 1;
    this.emit();
  }

  setSort(column: DashboardSortColumn) {
    this.sort = nextSort(this.sort, column);
    this.page = 1;
    this.emit();
  }

  setPage(page: number) {
    this.page = Math.max(1, Math.trunc(page) || 1);
    this.emit();
  }

  setPageSize(pageSize: number) {
    this.pageSize = Math.max(1, Math.trunc(pageSize) || DASHBOARD_PAGE_SIZE);
    this.page = 1;
    this.emit();
  }

  setMetric(metric: MetricKind) {
    this.metric = metric;
    this.emit();
  }

  async setPeriod(period: ChartPeriod): Promise<void> {
    if (!isChartPeriod(period)) return;
    const requestedPeriod = period;
    const historyVersion = ++this.historyVersion;
    if (this.period !== requestedPeriod) {
      this.period = requestedPeriod;
      this.nodeSeries = Object.create(null);
    }
    this.emit();
    await Promise.all(this.transport.nodes
      .filter(node => node.state !== "offline")
      .map(node => this.transport.read(node.id, "metrics.history", { node: node.id, period: requestedPeriod })
        .then(raw => {
          if (
            historyVersion !== this.historyVersion
            || requestedPeriod !== this.period
            || !matchesHistoryPeriod(raw, requestedPeriod)
          ) {
            return;
          }
          const samples = parseHistoryAnswer(raw);
          this.writeNodeSeries(node.id, requestedPeriod, samples);
          this.emit();
        })
        .catch(() => {})));
  }

  toggleSelectNode(nodeId: string) {
    this.selectedNodes = this.selectedNodes.includes(nodeId)
      ? this.selectedNodes.filter(id => id !== nodeId)
      : [...this.selectedNodes, nodeId];
    this.emit();
  }

  selectNodes(nodeIds: string[], selected: boolean) {
    if (selected) {
      this.selectedNodes = Array.from(new Set([...this.selectedNodes, ...nodeIds]));
    } else {
      const remove = new Set(nodeIds);
      this.selectedNodes = this.selectedNodes.filter(id => !remove.has(id));
    }
    this.emit();
  }

  clearSelection() {
    this.selectedNodes = [];
    this.emit();
  }

  async retryNode(nodeId: string): Promise<void> {
    const node = this.transport.nodes.find(item => item.id === nodeId);
    if (!node) return;
    const probeNode: NodeInfo = { ...node, state: "online" };
    try {
      const answer = await this.transport.read(node.id, "dashboard.summary", {});
      const primary = primaryNow(this.transport);
      const parsed = parseSummaryAnswer(probeNode, primary, answer);
      this.cardsMap.set(node.id, parsed.card);
      if (node.id === primary) this.fleetTags = parsed.fleetTags;
      this.finishFleetRead(`node:${node.id}`, this.loadVersion, "complete");
    } catch {
      const offlineCard = { ...placeholderCard(node, primaryNow(this.transport)), status: "offline" as const, up: false, state: "offline" as const };
      this.cardsMap.set(node.id, offlineCard);
      this.finishFleetRead(`node:${node.id}`, this.loadVersion, "failed");
    }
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

  private isOriginActive(origin: { requestId: number; viewEpoch: number; viewNodeId: string }): boolean {
    return this.activeRequestId === origin.requestId
      && this.viewEpoch === origin.viewEpoch
      && this.viewNodeId === origin.viewNodeId;
  }

  private recordStatus(
    kind: "ok" | "error",
    text: string,
    origin: { requestId: number; viewEpoch: number; viewNodeId: string; targetNodeId: string },
  ) {
    this.status = { ...origin, kind, text };
  }

  private stageConfirmation(
    targetNodeId: string,
    actionId: string,
    inputs: DashboardInputs,
    viewNodeId = this.viewNodeId,
  ): boolean {
    const node = this.transport.nodes.find(item => item.id === targetNodeId);
    const action = this.transport.catalogue(targetNodeId).find(item => item.id === actionId);
    if (!node || !action) {
      const requestId = ++this.nextRequestId;
      this.activeRequestId = requestId;
      this.recordStatus("error", en.failed, {
        requestId,
        viewEpoch: this.viewEpoch,
        viewNodeId,
        targetNodeId,
      });
      this.emit();
      return false;
    }
    // The shared transport's Inputs type still describes its scalar and upload callers.
    const request: Request = { node: targetNodeId, action: actionId, inputs: inputs as Inputs };
    this.status = undefined;
    this.pending = { action, node, request, stepUp: false, viewEpoch: this.viewEpoch, viewNodeId };
    this.emit();
    return true;
  }

  /** Opens the normal confirm dialog for a problem's fixing action (section 2.2: nothing changes state without it). */
  requestFix(problemId: string, viewNodeId = this.viewNodeId): boolean {
    const problem = this.cachedSnapshot.problems.find(item => item.id === problemId);
    if (!problem?.fix) return false;
    return this.stageConfirmation(problem.fix.targetNode, problem.fix.actionId, problem.fix.inputs, viewNodeId);
  }

  requestTagSet(nodeId: string, rawTag: string, viewNodeId = this.viewNodeId): boolean {
    const tag = rawTag.trim();
    if (!VALID_TAG.test(tag)) {
      const requestId = ++this.nextRequestId;
      this.activeRequestId = requestId;
      this.recordStatus("error", en.failed, {
        requestId,
        viewEpoch: this.viewEpoch,
        viewNodeId,
        targetNodeId: this.transport.primary,
      });
      this.emit();
      return false;
    }
    return this.stageConfirmation(this.transport.primary, "fleet.tag.set", { node: nodeId, tag }, viewNodeId);
  }

  requestTagRemove(nodeId: string, tag: string, viewNodeId = this.viewNodeId): boolean {
    return VALID_TAG.test(tag) && this.stageConfirmation(this.transport.primary, "fleet.tag.remove", { node: nodeId, tag }, viewNodeId);
  }

  requestFleetRun(scope: { tag?: string; nodes?: string[] }, viewNodeId = this.viewNodeId): boolean {
    const inputs = { action: this.fleetAction, inputs: {} };
    if (scope.tag) {
      return VALID_TAG.test(scope.tag)
        && this.stageConfirmation(this.transport.primary, "fleet.run", { ...inputs, tag: scope.tag }, viewNodeId);
    }
    const nodes = [...new Set(scope.nodes)];
    return nodes.length > 0 && nodes.length <= 64
      && this.stageConfirmation(this.transport.primary, "fleet.run", { ...inputs, nodes }, viewNodeId);
  }

  async confirmPending(proof = "", openJob?: (id: string) => void): Promise<void> {
    const current = this.pending;
    if (!current) return;
    const origin = {
      requestId: ++this.nextRequestId,
      viewEpoch: current.viewEpoch ?? this.viewEpoch,
      viewNodeId: current.viewNodeId ?? this.viewNodeId,
      targetNodeId: current.request.node,
    };
    if (origin.viewEpoch !== this.viewEpoch || origin.viewNodeId !== this.viewNodeId) {
      this.pending = undefined;
      this.emit();
      return;
    }
    this.activeRequestId = origin.requestId;
    const needsProof = current.stepUp === true || inputRisk(current.action, current.request.inputs) === "danger";
    const sentProof = needsProof ? proof : undefined;
    this.pending = undefined;
    this.status = undefined;
    this.busy = true;
    this.emit();
    try {
      const answer = await submit(this.transport, current.request, sentProof);
      if (!this.isOriginActive(origin)) return;
      if (needsStepUp(answer)) {
        if (sentProof !== undefined) throw new Error(en.failed);
        this.pending = { ...current, stepUp: true, viewEpoch: origin.viewEpoch, viewNodeId: origin.viewNodeId };
        return;
      }
      if (current.request.action === "fleet.tag.set" || current.request.action === "fleet.tag.remove") {
        const targetId = String(current.request.inputs.node ?? "");
        const updatedTags = Array.isArray(answer.fields?.tags)
          ? (answer.fields.tags as unknown[]).filter((x): x is string => typeof x === "string")
          : undefined;
        if (targetId && updatedTags) {
          this.fleetTags[targetId] = updatedTags;
        }
      }
      this.recordStatus("ok", answer.summary, origin);
      this.once = answer.once;
      if (answer.job) openJob?.(answer.job);
      await this.runRefresh(this.timeoutMs);
    } catch {
      if (this.isOriginActive(origin)) {
        this.recordStatus("error", en.failed, origin);
      }
    } finally {
      const active = this.isOriginActive(origin);
      if (this.activeRequestId === origin.requestId && this.busy) {
        this.busy = false;
        this.emit();
      } else if (active) {
        this.emit();
      }
    }
  }
}

const controllers = new WeakMap<AdminTransport, DashboardController>();

/** One controller for each primary: what is ticked or staged for one is not there for the next. */
export function dashboardFor(connection: AdminTransport, timeoutMs = NODE_TIMEOUT_MS): DashboardController {
  const transport = madeForPrimary(connection);
  let controller = controllers.get(transport);
  if (!controller) {
    controller = new DashboardController(transport, timeoutMs);
    controllers.set(transport, controller);
  }
  return controller;
}
