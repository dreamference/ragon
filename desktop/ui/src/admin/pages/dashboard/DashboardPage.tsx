import { useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { CheckStatus } from "../../CheckStatus";
import { checkText } from "../../english";
import { isolated } from "../../../i18n";
import { ActionForm, Confirmation, Once } from "../../ActionForm";
import { askAnchor, askRow } from "../../ask/anchors";
import type { Area } from "../../english";
import { jobsSnapshotKey } from "../jobs/JobsPage";
import {
  compareNullableNumber,
  compareText,
  nextSort,
  paginateRows,
  SortHeader,
  sortRows,
  TablePager,
  TableToolbar,
  type SortDirection,
  type SortState,
} from "../../TableToolbar";
import type { Action, AdminTransport, Inputs, NodeInfo, Session } from "../../transport";
import {
  DASHBOARD_PAGE_SIZE,
  dashboardFor,
  type DashboardSnapshot,
  type DashboardSortColumn,
} from "./dashboardController";
import {
  chartPeriods,
  fleetChartPoints,
  formatBridges,
  metricKinds,
  nodeChartPoints,
  type ChartPeriod,
  type FleetFilter,
  type MetricKind,
  type MetricSample,
  type NodeCardData,
} from "./dashboardModel";
import { dashboardText as t } from "./dashboardText";
import { Sparkline } from "./Sparkline";

export interface DashboardHandlers {
  retryFleet?(): void;
  onViewMode(mode: "cards" | "table"): void;
  onSearch(search: string): void;
  onStateFilter(state: FleetFilter["state"]): void;
  onTagFilter(tag: string): void;
  onClearFilters?(): void;
  onSort?(column: DashboardSortColumn): void;
  onPage?(page: number): void;
  onMetric(metric: MetricKind): void;
  onPeriod(period: ChartPeriod): void;
  onToggleSelect(nodeId: string): void;
  onSelectVisible?(nodeIds: string[], selected: boolean): void;
  onClearSelection?(): void;
  onFleetAction(actionId: string): void;
  onFleetRun(scope: { tag?: string; nodes?: string[] }): void;
  onFix(problemId: string): void;
  onRetryNode?(nodeId: string): void;
  onTagSet(nodeId: string, tag: string): void;
  onTagRemove(nodeId: string, tag: string): void;
  onConfirmPending(proof: string): void;
  onCancelPending(): void;
  onCloseOnce(): void;
  openArea(area: Area, nodeId?: string): void;
}

/** The anchor of a problem's one-click fix: the fix's action on the problem's node (fixForProblem's four). */
function fixAnchor(actionId: string, nodeId: string) {
  return actionId === "storage.clean" ? askAnchor("dashboard", "storage.clean", nodeId)
    : actionId === "server.stop" ? askAnchor("dashboard", "server.stop", nodeId)
    : actionId === "backup.now" ? askAnchor("dashboard", "backup.now", nodeId)
    : actionId === "update.run" ? askAnchor("dashboard", "update.run", nodeId)
    : {};
}

function gpuText({ name, inUse, untested }: NodeCardData["gpu"]): string {
  const said = inUse === null ? (name ?? t.unavailableValue) : t.gpuValue(name, inUse);
  return untested ? t.untestedChip(said) : said;
}

function nodeFieldStrings(card: NodeCardData) {
  const offline = card.status === "offline" || !card.up;
  const statusText = card.status === "loading" || card.status === "slow" ? t.slowNode : card.up ? t.up : t.down;
  const hasAnyBridge = card.bridges.signal || card.bridges.telegram || card.bridges.discord || card.bridges.matrix;
  const sessions = offline || card.sessions === null ? t.unavailableValue : String(card.sessions);
  return {
    offline,
    statusText,
    model: offline && card.model === null ? t.unavailableValue : (card.model ?? t.noModel),
    sessions: offline || card.sessionCapacity === null ? sessions : t.sessionsWithCapacity(sessions, card.sessionCapacity),
    memory: offline && card.memory.totalGb === 0 ? t.unavailableValue : t.memoryValue(card.memory.usedGb, card.memory.totalGb),
    gpu: offline && card.gpu.name === null ? t.unavailableValue : gpuText(card.gpu),
    temperature: offline && card.temperatureC === null ? t.unavailableValue : t.temperatureValue(card.temperatureC),
    version: offline && card.version === "—" ? t.unavailableValue : isolated(card.version),
    backup: offline && card.lastBackup.state === "none" && card.lastBackup.when === null
      ? t.unavailableValue
      : t.backupValue(card.lastBackup.state, card.lastBackup.when),
    bridges: offline && !hasAnyBridge ? t.unavailableValue : formatBridges(card.bridges),
  };
}

function TagControls({ card, canTag, busy, onTagSet, onTagRemove }: {
  card: NodeCardData; canTag: boolean; busy: boolean;
  onTagSet(nodeId: string, tag: string): void; onTagRemove(nodeId: string, tag: string): void;
}) {
  const [draft, setDraft] = useState("");
  return <div className="admin-node-tags">
    {card.tags.length === 0 ? <span>{t.noTags}</span> : card.tags.map(tag => <span key={tag} className="admin-tag">
      <span>{tag}</span>
      {canTag && <button type="button" disabled={busy} aria-label={t.removeTagOn(tag, card.name)}
        {...askRow("dashboard", "fleet.tag.remove", tag, card.id)}
        onClick={() => onTagRemove(card.id, tag)}>×</button>}
    </span>)}
    {canTag && <form onSubmit={event => {
      event.preventDefault();
      if (draft.trim()) { onTagSet(card.id, draft); setDraft(""); }
    }}>
      <input {...askAnchor("dashboard", "fleet.tag.set.tag", card.id)} aria-label={t.newTagFor(card.name)} value={draft} placeholder={t.newTag}
        autoComplete="off" onChange={event => setDraft(event.target.value)} />
      <button type="submit" disabled={busy || !draft.trim()}>{t.addTag}</button>
    </form>}
  </div>;
}

function OfflineRecoveryActions({ card, busy, handlers }: {
  card: NodeCardData; busy: boolean; handlers: DashboardHandlers;
}) {
  return <div className="admin-fleet-actions">
    <button type="button" data-admin-control={`dashboard.retry-node.${card.id}`} disabled={busy}
      onClick={() => handlers.onRetryNode?.(card.id)}>{t.retryNodeCheck}</button>
    <button type="button" data-admin-control={`dashboard.open-node.${card.id}`}
      onClick={() => handlers.openArea("nodes", card.id)}>{t.openArea(t.tileNames.nodes)}</button>
  </div>;
}

function NodeDetailsList({ card }: { card: NodeCardData }) {
  const fields = nodeFieldStrings(card);
  return <dl className="admin-node-fields">
    <dt>{t.stateColumn}</dt><dd {...askAnchor("dashboard", "fact.dashboard.state", card.id)}>{fields.statusText}</dd>
    <dt>{t.servedModel}</dt><dd {...askAnchor("dashboard", "fact.dashboard.served-model", card.id)}>{fields.model}</dd>
    <dt>{t.sessionsInUse}</dt><dd {...askAnchor("dashboard", "fact.dashboard.sessions", card.id)}>{fields.sessions}</dd>
    <dt>{t.memory}</dt><dd {...askAnchor("dashboard", "fact.dashboard.memory", card.id)}>{fields.memory}</dd>
    <dt>{t.gpu}</dt><dd {...askAnchor("dashboard", "fact.dashboard.gpu", card.id)}>{fields.gpu}</dd>
    <dt>{t.temperature}</dt><dd {...askAnchor("dashboard", "fact.dashboard.temperature", card.id)}>{fields.temperature}</dd>
    <dt>{t.version}</dt><dd {...askAnchor("dashboard", "fact.dashboard.version", card.id)}>{fields.version}</dd>
    <dt>{t.lastBackup}</dt><dd {...askAnchor("dashboard", "fact.dashboard.last-backup", card.id)}>{fields.backup}</dd>
    <dt>{t.bridges}</dt><dd {...askAnchor("dashboard", "fact.dashboard.bridges", card.id)}>{fields.bridges}</dd>
  </dl>;
}

function NodeCard({ card, points, metricLabel, compact, canTag, busy, handlers }: {
  card: NodeCardData; points: number[]; metricLabel: string; compact: boolean;
  canTag: boolean; busy: boolean; handlers: DashboardHandlers;
}) {
  const fields = nodeFieldStrings(card);
  const roleLabel = card.role === "primary" ? t.primaryRole : t.memberRole;
  if (compact) {
    return <article className="admin-node-card" data-node={card.id} data-status={card.status}>
      <header><h3>{card.name}</h3> <span>{roleLabel} · {fields.statusText}</span></header>
      {card.accountWriterNotice && <p role="status">{card.accountWriterNotice}</p>}
      {fields.offline ? <OfflineRecoveryActions card={card} busy={busy} handlers={handlers} />
        : <button type="button" onClick={() => handlers.openArea("nodes", card.id)}>{t.openArea(t.tileNames.nodes)}</button>}
      <details><summary>{t.more}</summary>
        {fields.offline && <p>{t.offlineTelemetryNotice}</p>}
        {!card.paired && <p>{t.unpairedNotice}: <code>{t.unpairedCommand(card.name)}</code></p>}
        <NodeDetailsList card={card} />
        <TagControls card={card} canTag={canTag} busy={busy} onTagSet={handlers.onTagSet} onTagRemove={handlers.onTagRemove} />
        <Sparkline points={points} label={t.nodeChartLabel(card.name, metricLabel)} />
      </details>
    </article>;
  }
  return <article className="admin-node-card" data-node={card.id} data-status={card.status}>
    <header><h3>{card.name}</h3> <span>{roleLabel} · {fields.statusText}</span></header>
    {card.accountWriterNotice && <p role="status">{card.accountWriterNotice}</p>}
    {fields.offline && <p>{t.offlineTelemetryNotice}</p>}
    {fields.offline && <OfflineRecoveryActions card={card} busy={busy} handlers={handlers} />}
    {!card.paired && <p>{t.unpairedNotice}: <code>{t.unpairedCommand(card.name)}</code></p>}
    <NodeDetailsList card={card} />
    <TagControls card={card} canTag={canTag} busy={busy} onTagSet={handlers.onTagSet} onTagRemove={handlers.onTagRemove} />
    <Sparkline points={points} label={t.nodeChartLabel(card.name, metricLabel)} />
  </article>;
}

function seriesForSelectedPeriod(state: DashboardSnapshot): Record<string, MetricSample[]> {
  if (state.seriesByPeriod) {
    if (!Object.prototype.hasOwnProperty.call(state.seriesByPeriod, state.period)) {
      return {};
    }
    return state.seriesByPeriod[state.period] ?? {};
  }
  if (state.seriesPeriod !== undefined && state.seriesPeriod !== state.period) {
    return {};
  }
  return state.series;
}

const dashboardComparators: Record<
  DashboardSortColumn,
  (a: NodeCardData, b: NodeCardData, dir: SortDirection) => number
> = {
  name: (a, b, dir) => compareText(a.name, b.name, dir),
  state: (a, b, dir) => compareText(nodeFieldStrings(a).statusText, nodeFieldStrings(b).statusText, dir),
  model: (a, b, dir) => compareText(a.model ?? "", b.model ?? "", dir),
  sessions: (a, b, dir) =>
    compareNullableNumber(
      a.status === "offline" || !a.up ? null : a.sessions,
      b.status === "offline" || !b.up ? null : b.sessions,
      dir,
    ),
  memory: (a, b, dir) =>
    compareNullableNumber(
      (a.status === "offline" || !a.up) && a.memory.totalGb === 0 ? null : a.memory.usedGb,
      (b.status === "offline" || !b.up) && b.memory.totalGb === 0 ? null : b.memory.usedGb,
      dir,
    ),
  temperature: (a, b, dir) => compareNullableNumber(a.temperatureC, b.temperatureC, dir),
  version: (a, b, dir) => compareText(a.version === "—" ? "" : a.version, b.version === "—" ? "" : b.version, dir),
  backup: (a, b, dir) => compareText(a.lastBackup.when ?? "", b.lastBackup.when ?? "", dir),
};

/** The inputs as a confirmation words them: the node a tag is for by its name. */
function shownInputs(inputs: Inputs, cards: NodeCardData[]): Inputs {
  const card = cards.find(item => item.id === inputs.node);
  return card ? { ...inputs, node: card.name } : inputs;
}

export function DashboardView({ state, node, session, phone, primaryCatalogue, jobsCount, dashboardActions, transport, openJob, handlers }: {
  state: DashboardSnapshot; node: NodeInfo; session: Session; phone: boolean;
  primaryCatalogue: Action[]; jobsCount: number; dashboardActions: Action[];
  transport: AdminTransport; openJob(id: string): void; handlers: DashboardHandlers;
}) {
  const [localSort, setLocalSort] = useState<SortState<DashboardSortColumn>>();
  const [localPage, setLocalPage] = useState(1);

  const canTag = primaryCatalogue.some(action => action.id === "fleet.tag.set");
  const fleetRunEntry = primaryCatalogue.find(action => action.id === "fleet.run");
  const canBulkRun = Boolean(fleetRunEntry);
  const fleetChoices = Array.isArray(fleetRunEntry?.inputs.action?.kind)
    ? fleetRunEntry.inputs.action.kind : ["status", "host.check", "update.run"];
  const metricLabel = t.metrics[state.metric];
  const periodSeries = seriesForSelectedPeriod(state);
  const fleetPoints = fleetChartPoints(periodSeries, state.metric);
  const onlineCount = state.cards.filter(card => card.up).length;
  const totalSessions = state.cards.filter(card => card.up).reduce((sum, card) => sum + (card.sessions ?? 0), 0);
  const serversUp = state.cards.filter(card => card.serverUp).length;
  const activeBridges = Array.from(new Set(state.cards.flatMap(card => [
    card.bridges.signal ? "Signal" : "",
    card.bridges.telegram ? "Telegram" : "",
    card.bridges.discord ? "Discord" : "",
    card.bridges.matrix ? "Matrix" : "",
  ].filter(Boolean))));
  const versions = Array.from(new Set(state.cards.map(card => card.version).filter(v => v !== "—")));
  const healthKnown = state.fleetCheck.phase === "complete";
  const tiles: { area: Area; title: string; detail: string }[] = [
    { area: "nodes", title: t.tileNames.nodes, detail: healthKnown ? t.tileOnline(onlineCount, state.cards.length) : "—" },
    { area: "server", title: t.tileNames.server, detail: healthKnown ? t.tileServing(serversUp, totalSessions) : "—" },
    { area: "jobs", title: t.tileNames.jobs, detail: t.tileJobs(jobsCount) },
    { area: "accounts", title: t.tileNames.accounts, detail: session.user ? t.tileSignedIn(session.user) : t.tileLocalAdmin },
    { area: "remote", title: t.tileNames.remote, detail: t.tileEndpoints(state.cards.length) },
    { area: "messengers", title: t.tileNames.messengers, detail: activeBridges.length ? activeBridges.join(", ") : t.bridgesOff },
    { area: "updates", title: t.tileNames.updates, detail: versions.length ? isolated(versions.join(", ")) : "—" },
    { area: "host", title: t.tileNames.host, detail: healthKnown ? t.tileWarnings(state.problems.length) : "—" },
    { area: "audit", title: t.tileNames.audit, detail: t.tileAudit },
  ];
  const statusMessage = state.status
    ? (state.status.viewNodeId === node.id ? state.status.text : "")
    : state.message;

  const activeSort = state.sort ?? localSort;
  const activePage = state.page ?? localPage;
  const activePageSize = state.pageSize ?? DASHBOARD_PAGE_SIZE;
  const sortedCards = sortRows(state.filtered, activeSort, dashboardComparators);
  const { pageRows, currentPage, totalPages, startIndex, endIndex } = paginateRows(
    sortedCards,
    activePage,
    activePageSize,
  );

  const isFiltered =
    state.filter.search.trim() !== ""
    || state.filter.state !== "all"
    || state.filter.tag !== "";

  const clearFilters = () => {
    if (handlers.onClearFilters) {
      handlers.onClearFilters();
    } else {
      handlers.onSearch("");
      handlers.onStateFilter("all");
      handlers.onTagFilter("");
    }
    setLocalPage(1);
  };

  const handleSort = (column: DashboardSortColumn) => {
    if (handlers.onSort) {
      handlers.onSort(column);
    } else {
      setLocalSort(prev => nextSort(prev, column));
      setLocalPage(1);
    }
  };

  const handlePage = (nextPage: number) => {
    if (handlers.onPage) {
      handlers.onPage(nextPage);
    } else {
      setLocalPage(nextPage);
    }
  };

  const visibleSelectedIds = state.filtered
    .filter(card => state.selectedNodes.includes(card.id))
    .map(card => card.id);
  const excludedSelectedCount = state.selectedNodes.length - visibleSelectedIds.length;
  const selectionSummary = canBulkRun
    ? t.selectedScoped(visibleSelectedIds.length, state.filtered.length, isFiltered, excludedSelectedCount)
    : "";
  const allPageSelected = pageRows.length > 0 && pageRows.every(card => state.selectedNodes.includes(card.id));

  return <div className="admin-dashboard">
    <section {...askAnchor("dashboard", "fact.dashboard.problems")} className="admin-dashboard-problems" aria-label={t.problemsTitle}>
      <h2>{t.problemsTitle}</h2>
      <CheckStatus id="fleet" check={state.fleetCheck} retry={handlers.retryFleet} failure={checkText.fleetFailed} />
      {state.problems.length === 0 ? state.fleetCheck.phase === "complete" && <p>{t.noProblems(state.cards.length)}</p> : <ul>
        {state.problems.map(problem => <li key={problem.id} data-problem-kind={problem.kind}>
          <span><strong>{problem.message}</strong>{problem.detail ? ` ${problem.detail}` : ""}</span>{" "}
          {problem.fix && <button type="button" disabled={state.busy} {...fixAnchor(problem.fix.actionId, problem.nodeId)}
            onClick={() => handlers.onFix(problem.id)}>{problem.fix.label}</button>}{" "}
          <button type="button" onClick={() => handlers.openArea(problem.area, problem.nodeId)}>{problem.openLabel}</button>
        </li>)}
      </ul>}
    </section>

    {statusMessage && <p role="status">{statusMessage}</p>}

    <TableToolbar
      controlPrefix="dashboard"
      ariaLabel={t.fleetToolbar}
      leading={<div role="group" aria-label={t.layoutGroup}>
        <button type="button" aria-pressed={state.view === "cards"}
          onClick={() => handlers.onViewMode("cards")}>{t.cardsView}</button>
        <button type="button" aria-pressed={state.view === "table"}
          onClick={() => handlers.onViewMode("table")}>{t.tableView}</button>
      </div>}
      searchAnchor={askAnchor("dashboard", "dashboard.search")}
      filterLabel={t.searchNodes}
      filterPlaceholder={t.searchPlaceholder}
      search={state.filter.search}
      onSearch={value => { handlers.onSearch(value); setLocalPage(1); }}
      filters={<>
        <label>{t.filterState}
          <select {...askAnchor("dashboard", "dashboard.filter-state")} aria-label={t.filterState} value={state.filter.state}
            onChange={event => { handlers.onStateFilter(event.target.value as FleetFilter["state"]); setLocalPage(1); }}>
            <option value="all">{t.allStates}</option>
            <option value="online">{t.onlineOnly}</option>
            <option value="offline">{t.offlineOnly}</option>
            <option value="problems">{t.withProblems}</option>
          </select></label>
        <label>{t.filterTag}
          <select {...askAnchor("dashboard", "dashboard.filter-tag")} aria-label={t.filterTag} value={state.filter.tag}
            onChange={event => { handlers.onTagFilter(event.target.value); setLocalPage(1); }}>
            <option value="">{t.allTags}</option>
            {state.tags.map(tag => <option key={tag} value={tag}>{tag}</option>)}
          </select></label>
      </>}
      isFiltered={isFiltered}
      onClearFilters={clearFilters}
      clearFiltersLabel={t.clearFilters}
      countText={t.showingNodesPaged(startIndex, endIndex, state.filtered.length, state.cards.length)}
      currentPage={currentPage}
      totalPages={totalPages}
      onPage={handlePage}
      selection={canBulkRun ? {
        summary: selectionSummary || undefined,
        hasSelection: state.selectedNodes.length > 0,
        onClearSelection: handlers.onClearSelection,
        actions: <>
          <label>{t.fleetAction}
            <select {...askAnchor("dashboard", "fleet.run.action")} aria-label={t.fleetAction} value={state.fleetAction}
              onChange={event => handlers.onFleetAction(event.target.value)}>
              {fleetChoices.map(choice => <option key={choice} value={choice}>{choice}</option>)}
            </select></label>
          {state.filter.tag && <button type="button" disabled={state.busy}
            onClick={() => handlers.onFleetRun({ tag: state.filter.tag })}>{t.runOnTag(state.filter.tag)}</button>}
          {visibleSelectedIds.length > 0 && <button type="button" data-admin-control="dashboard.run-selected" disabled={state.busy}
            onClick={() => handlers.onFleetRun({ nodes: visibleSelectedIds })}>
            {t.runOnSelectedScoped(visibleSelectedIds.length, isFiltered)}
          </button>}
        </>,
      } : undefined}
    />

    {state.filtered.length === 0 ? <div role="status">
      <p>{t.noMatchingNodes}</p>
      {isFiltered && <button type="button" data-admin-control="dashboard.empty-clear-filters"
        onClick={clearFilters}>{t.clearFilters}</button>}
    </div>
      : state.view === "cards" || phone ? <section className="admin-node-cards" aria-label={t.fleetCardsLabel}>
        {pageRows.map(card => <NodeCard key={card.id} card={card}
          points={nodeChartPoints(periodSeries[card.id] ?? [], state.metric)}
          metricLabel={metricLabel} compact={phone && state.view === "table"}
          canTag={canTag} busy={state.busy} handlers={handlers} />)}
      </section>
      : <table className="admin-fleet-table">
        <thead><tr>
          {canBulkRun && <th scope="col">
            <input type="checkbox" data-ask-part="dashboard.select-node" data-admin-control="dashboard.select-visible"
              aria-label={t.selectVisibleNodes(pageRows.length)}
              checked={allPageSelected}
              onChange={event => {
                if (handlers.onSelectVisible) {
                  handlers.onSelectVisible(pageRows.map(card => card.id), event.target.checked);
                } else {
                  for (const card of pageRows) {
                    if (state.selectedNodes.includes(card.id) !== event.target.checked) {
                      handlers.onToggleSelect(card.id);
                    }
                  }
                }
              }} />
          </th>}
          <SortHeader column="name" label={t.nodeColumn} sort={activeSort} onSort={handleSort} controlPrefix="dashboard" />
          <SortHeader column="state" label={t.stateColumn} sort={activeSort} onSort={handleSort} controlPrefix="dashboard" />
          <SortHeader column="model" label={t.servedModel} sort={activeSort} onSort={handleSort} controlPrefix="dashboard" />
          <SortHeader column="sessions" label={t.sessionsInUse} sort={activeSort} onSort={handleSort} controlPrefix="dashboard" />
          <SortHeader column="memory" label={t.memory} sort={activeSort} onSort={handleSort} controlPrefix="dashboard" />
          <th scope="col">{t.gpu}</th>
          <SortHeader column="temperature" label={t.temperature} sort={activeSort} onSort={handleSort} controlPrefix="dashboard" />
          <SortHeader column="version" label={t.version} sort={activeSort} onSort={handleSort} controlPrefix="dashboard" />
          <SortHeader column="backup" label={t.lastBackup} sort={activeSort} onSort={handleSort} controlPrefix="dashboard" />
          <th scope="col">{t.bridges}</th>
          <th scope="col">{t.tags}</th>
          <th scope="col">{metricLabel}</th>
        </tr></thead>
        <tbody>{pageRows.map(card => {
          const fields = nodeFieldStrings(card);
          const points = nodeChartPoints(periodSeries[card.id] ?? [], state.metric);
          return <tr key={card.id} data-node={card.id} data-status={card.status}>
            {canBulkRun && <td><input {...askAnchor("dashboard", "dashboard.select-node", card.id)} type="checkbox" aria-label={t.selectNode(card.name)}
              checked={state.selectedNodes.includes(card.id)}
              onChange={() => handlers.onToggleSelect(card.id)} /></td>}
            <th scope="row">{card.name} ({card.role === "primary" ? t.primaryRole : t.memberRole})
              {card.accountWriterNotice && <div role="status">{card.accountWriterNotice}</div>}
              {!card.paired && <div>{t.unpairedNotice}: <code>{t.unpairedCommand(card.name)}</code></div>}
              {fields.offline && <OfflineRecoveryActions card={card} busy={state.busy} handlers={handlers} />}</th>
            <td {...askAnchor("dashboard", "fact.dashboard.state", card.id)}>{fields.statusText}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.served-model", card.id)}>{fields.model}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.sessions", card.id)}>{fields.sessions}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.memory", card.id)}>{fields.memory}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.gpu", card.id)}>{fields.gpu}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.temperature", card.id)}>{fields.temperature}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.version", card.id)}>{fields.version}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.last-backup", card.id)}>{fields.backup}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.bridges", card.id)}>{fields.bridges}</td>
            <td><TagControls card={card} canTag={canTag} busy={state.busy}
              onTagSet={handlers.onTagSet} onTagRemove={handlers.onTagRemove} /></td>
            <td><Sparkline width={84} height={24} points={points}
              label={t.nodeChartLabel(card.name, metricLabel)} /></td>
          </tr>;
        })}</tbody>
      </table>}

    {totalPages > 1 && <TablePager currentPage={currentPage} totalPages={totalPages} onPage={handlePage} controlPrefix="dashboard-bottom" />}

    <section className="admin-fleet-charts" aria-label={t.chartsTitle}>
      <h2>{t.chartsTitle}</h2>
      <label>{t.metricLabel}
        <select {...askAnchor("dashboard", "dashboard.metric")} aria-label={t.metricLabel} value={state.metric}
          onChange={event => handlers.onMetric(event.target.value as MetricKind)}>
          {metricKinds.map(kind => <option key={kind} value={kind}>{t.metrics[kind]}</option>)}
        </select></label>
      <label>{t.periodLabel}
        <select {...askAnchor("dashboard", "dashboard.period")} aria-label={t.periodLabel} value={state.period}
          onChange={event => void handlers.onPeriod(event.target.value as ChartPeriod)}>
          {chartPeriods.map(period => <option key={period} value={period}>{t.periods[period]}</option>)}
        </select></label>
      <Sparkline width={320} height={64} points={fleetPoints}
        label={t.fleetChartLabel(metricLabel, state.period)} />
      <p>{t.historyLocal}</p>
    </section>

    <section className="admin-fleet-tiles" aria-label={t.tilesTitle}>
      <h2>{t.tilesTitle}</h2>
      {tiles.map(tile => <article key={tile.area} className="admin-tile">
        <h3>{tile.title}</h3>
        <p>{tile.detail}</p>
        <button type="button" onClick={() => handlers.openArea(tile.area, node.id)}>{t.openArea(tile.title)}</button>
      </article>)}
    </section>

    {dashboardActions.map(action =>
      <ActionForm key={action.id} {...{ action, node, session, transport, openJob }} />)}

    {state.pending && <Confirmation action={state.pending.action} inputs={shownInputs(state.pending.request.inputs, state.cards)}
      node={state.pending.node} accounts={session.accounts} stepUp={state.pending.stepUp}
      close={handlers.onCancelPending} confirm={proof => handlers.onConfirmPending(proof)} />}
    {state.once && <Once values={state.once} close={handlers.onCloseOnce} />}
  </div>;
}

export function DashboardPage({ node, session, transport, openJob, openArea, phone = false }: {
  node: NodeInfo; session: Session; transport: AdminTransport;
  openJob(id: string): void; openArea(area: Area, nodeId?: string): void; phone?: boolean;
}) {
  const controller = dashboardFor(transport);
  controller.selectViewNode(node.id);
  const state = useSyncExternalStore(controller.subscribe, controller.snapshot, controller.snapshot);
  useEffect(() => {
    void controller.ensureLoaded();
    const epoch = controller.currentViewEpoch();
    return () => controller.leaveView(epoch);
  }, [controller, node.id]);
  const subscribeJobs = useMemo(() => transport.watchJobs ?? (() => () => {}), [transport]);
  const jobsSnap = useSyncExternalStore(
    subscribeJobs,
    () => jobsSnapshotKey(transport),
    () => jobsSnapshotKey(transport),
  );
  void jobsSnap;
  const primaryCatalogue = transport.catalogue(transport.primary);
  // The run on several nodes has its own controls beside the table.
  const dashboardActions = transport.catalogue(node.id).filter(action => action.area === "dashboard" && action.id !== "fleet.run");
  const jobsCount = transport.nodes.reduce((sum, item) => sum + transport.jobs(item.id).length, 0);
  const handlers: DashboardHandlers = {
    retryFleet: () => { void controller.load(); },
    onViewMode: mode => controller.setViewMode(mode),
    onSearch: search => controller.setSearch(search),
    onStateFilter: filterState => controller.setStateFilter(filterState),
    onTagFilter: tag => controller.setTagFilter(tag),
    onClearFilters: () => controller.clearFilters(),
    onSort: column => controller.setSort(column),
    onPage: page => controller.setPage(page),
    onMetric: metric => controller.setMetric(metric),
    onPeriod: period => { void controller.setPeriod(period); },
    onToggleSelect: nodeId => controller.toggleSelectNode(nodeId),
    onSelectVisible: (nodeIds, selected) => controller.selectNodes(nodeIds, selected),
    onClearSelection: () => controller.clearSelection(),
    onFleetAction: actionId => controller.setFleetAction(actionId),
    onFleetRun: scope => { controller.requestFleetRun(scope, node.id); },
    onFix: problemId => { controller.requestFix(problemId, node.id); },
    onRetryNode: nodeId => { void controller.retryNode(nodeId); },
    onTagSet: (nodeId, tag) => { controller.requestTagSet(nodeId, tag, node.id); },
    onTagRemove: (nodeId, tag) => { controller.requestTagRemove(nodeId, tag, node.id); },
    onConfirmPending: proof => { void controller.confirmPending(proof, openJob); },
    onCancelPending: () => controller.cancelPending(),
    onCloseOnce: () => controller.closeOnce(),
    openArea,
  };
  return <DashboardView {...{ state, node, session, phone, primaryCatalogue, jobsCount, dashboardActions, transport, openJob, handlers }} />;
}
