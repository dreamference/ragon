import { CheckStatus } from "../../CheckStatus";
import { checkText } from "../../english";
import { useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { ActionForm, Confirmation, Once } from "../../ActionForm";
import { askAnchor, askRow } from "../../ask/anchors";
import type { Area } from "../../english";
import type { Action, AdminTransport, NodeInfo, Session } from "../../transport";
import { jobsSnapshotKey } from "../jobs/JobsPage";
import { dashboardFor, type DashboardSnapshot } from "./dashboardController";
import {
  chartPeriods, fleetChartPoints, formatBridges, metricKinds, nodeChartPoints,
  type ChartPeriod, type FleetFilter, type MetricKind, type MetricSample, type NodeCardData,
} from "./dashboardModel";
import { dashboardText as t } from "./dashboardText";
import { Sparkline } from "./Sparkline";

export interface DashboardHandlers {
  retryFleet?(): void;
  onViewMode(mode: "cards" | "table"): void;
  onSearch(search: string): void;
  onStateFilter(state: FleetFilter["state"]): void;
  onTagFilter(tag: string): void;
  onMetric(metric: MetricKind): void;
  onPeriod(period: ChartPeriod): void;
  onToggleSelect(nodeId: string): void;
  onFleetAction(actionId: string): void;
  onFleetRun(scope: { tag?: string; nodes?: string[] }): void;
  onFix(problemId: string): void;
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

function TagControls({ card, canTag, busy, onTagSet, onTagRemove }: {
  card: NodeCardData; canTag: boolean; busy: boolean;
  onTagSet(nodeId: string, tag: string): void; onTagRemove(nodeId: string, tag: string): void;
}) {
  const [draft, setDraft] = useState("");
  return <div className="admin-node-tags">
    {card.tags.length === 0 ? <span>{t.noTags}</span> : card.tags.map(tag => <span key={tag} className="admin-tag">
      <span>{tag}</span>
      {canTag && <button type="button" disabled={busy} aria-label={`${t.removeTag(tag)} on ${card.name}`}
        {...askRow("dashboard", "fleet.tag.remove", tag, card.id)}
        onClick={() => onTagRemove(card.id, tag)}>×</button>}
    </span>)}
    {canTag && <form onSubmit={event => {
      event.preventDefault();
      if (draft.trim()) { onTagSet(card.id, draft); setDraft(""); }
    }}>
      <input {...askAnchor("dashboard", "fleet.tag.set.tag", card.id)} aria-label={`${t.newTag} for ${card.name}`} value={draft} placeholder={t.newTag}
        autoComplete="off" onChange={event => setDraft(event.target.value)} />
      <button type="submit" disabled={busy || !draft.trim()}>{t.addTag}</button>
    </form>}
  </div>;
}

function NodeDetailsList({ card }: { card: NodeCardData }) {
  const statusText = card.status === "loading" || card.status === "slow" ? t.slowNode : card.up ? t.up : t.down;
  return <dl className="admin-node-fields">
    <dt>State</dt><dd {...askAnchor("dashboard", "fact.dashboard.state", card.id)}>{statusText}</dd>
    <dt>{t.servedModel}</dt><dd {...askAnchor("dashboard", "fact.dashboard.served-model", card.id)}>{card.model ?? t.noModel}</dd>
    <dt>{t.sessionsInUse}</dt><dd {...askAnchor("dashboard", "fact.dashboard.sessions", card.id)}>{card.sessions}</dd>
    <dt>{t.memory}</dt><dd {...askAnchor("dashboard", "fact.dashboard.memory", card.id)}>{t.memoryValue(card.memory.usedGb, card.memory.totalGb)}</dd>
    <dt>{t.gpu}</dt><dd {...askAnchor("dashboard", "fact.dashboard.gpu", card.id)}>{t.gpuValue(card.gpu.name, card.gpu.inUse)}</dd>
    <dt>{t.temperature}</dt><dd {...askAnchor("dashboard", "fact.dashboard.temperature", card.id)}>{t.temperatureValue(card.temperatureC)}</dd>
    <dt>{t.version}</dt><dd {...askAnchor("dashboard", "fact.dashboard.version", card.id)}>{card.version}</dd>
    <dt>{t.lastBackup}</dt><dd {...askAnchor("dashboard", "fact.dashboard.last-backup", card.id)}>{t.backupValue(card.lastBackup.state, card.lastBackup.when)}</dd>
    <dt>{t.bridges}</dt><dd {...askAnchor("dashboard", "fact.dashboard.bridges", card.id)}>{formatBridges(card.bridges)}</dd>
  </dl>;
}

function NodeCard({ card, points, metricLabel, compact, canTag, busy, handlers }: {
  card: NodeCardData; points: number[]; metricLabel: string; compact: boolean;
  canTag: boolean; busy: boolean; handlers: DashboardHandlers;
}) {
  const statusText = card.status === "loading" || card.status === "slow" ? t.slowNode : card.up ? t.up : t.down;
  const roleLabel = card.role === "primary" ? t.primaryRole : t.memberRole;
  if (compact) {
    return <article className="admin-node-card" data-node={card.id} data-status={card.status}>
      <header><h3>{card.name}</h3> <span>{roleLabel} · {statusText}</span></header>
      <button type="button" onClick={() => handlers.openArea("nodes", card.id)}>{t.openArea(t.tileNames.nodes)}</button>
      <details><summary>{t.more}</summary>
        {!card.paired && <p>{t.unpairedNotice}: <code>{t.unpairedCommand(card.name)}</code></p>}
        <NodeDetailsList card={card} />
        <TagControls card={card} canTag={canTag} busy={busy} onTagSet={handlers.onTagSet} onTagRemove={handlers.onTagRemove} />
        <Sparkline points={points} label={t.nodeChartLabel(card.name, metricLabel)} />
      </details>
    </article>;
  }
  return <article className="admin-node-card" data-node={card.id} data-status={card.status}>
    <header><h3>{card.name}</h3> <span>{roleLabel} · {statusText}</span></header>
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

export function DashboardView({ state, node, session, phone, primaryCatalogue, jobsCount, dashboardActions, transport, openJob, handlers }: {
  state: DashboardSnapshot; node: NodeInfo; session: Session; phone: boolean;
  primaryCatalogue: Action[]; jobsCount: number; dashboardActions: Action[];
  transport: AdminTransport; openJob(id: string): void; handlers: DashboardHandlers;
}) {
  const canTag = primaryCatalogue.some(action => action.id === "fleet.tag.set");
  const fleetRunEntry = primaryCatalogue.find(action => action.id === "fleet.run");
  const fleetChoices = Array.isArray(fleetRunEntry?.inputs.action?.kind)
    ? fleetRunEntry.inputs.action.kind : ["status", "host.check", "update.run"];
  const metricLabel = t.metrics[state.metric];
  const periodSeries = seriesForSelectedPeriod(state);
  const fleetPoints = fleetChartPoints(periodSeries, state.metric);
  const onlineCount = state.cards.filter(card => card.up).length;
  const totalSessions = state.cards.reduce((sum, card) => sum + card.sessions, 0);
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
    { area: "nodes", title: t.tileNames.nodes, detail: healthKnown ? `${onlineCount} of ${state.cards.length} online` : "—" },
    { area: "server", title: t.tileNames.server, detail: healthKnown ? `${serversUp} serving · ${totalSessions} sessions` : "—" },
    { area: "jobs", title: t.tileNames.jobs, detail: `${jobsCount} job(s)` },
    { area: "accounts", title: t.tileNames.accounts, detail: session.user ? `Signed in: ${session.user}` : "Local admin" },
    { area: "remote", title: t.tileNames.remote, detail: `${state.cards.length} fleet endpoint(s)` },
    { area: "messengers", title: t.tileNames.messengers, detail: activeBridges.length ? activeBridges.join(", ") : t.bridgesOff },
    { area: "updates", title: t.tileNames.updates, detail: versions.length ? versions.join(", ") : "—" },
    { area: "host", title: t.tileNames.host, detail: healthKnown ? `${state.problems.length} active warning(s)` : "—" },
    { area: "audit", title: t.tileNames.audit, detail: "Admin action log" },
  ];
  const statusMessage = state.status
    ? (state.status.viewNodeId === node.id ? state.status.text : "")
    : state.message;

  return <div className="admin-dashboard">
    <section {...askAnchor("dashboard", "fact.dashboard.problems")} className="admin-dashboard-problems" aria-label={t.problemsTitle}>
      <h2>{t.problemsTitle}</h2>
      <CheckStatus id="fleet" check={state.fleetCheck} retry={handlers.retryFleet} failure={checkText.fleetFailed} />
      {state.problems.length === 0 ? state.fleetCheck.phase === "complete" && <p>{t.noProblems(state.cards.length)}</p> : <ul>
        {state.problems.map(problem => <li key={problem.id} data-ask-part="fact.dashboard.problems" data-ask-node={problem.nodeId} data-problem-kind={problem.kind}>
          <span><strong>{problem.message}</strong>{problem.detail ? ` ${problem.detail}` : ""}</span>{" "}
          {problem.fix && <button type="button" disabled={state.busy} {...fixAnchor(problem.fix.actionId, problem.nodeId)}
            onClick={() => handlers.onFix(problem.id)}>{problem.fix.label}</button>}{" "}
          <button type="button" onClick={() => handlers.openArea(problem.area, problem.nodeId)}>{problem.openLabel}</button>
        </li>)}
      </ul>}
    </section>

    {statusMessage && <p role="status">{statusMessage}</p>}

    <section className="admin-dashboard-controls" aria-label={t.fleetToolbar}>
      <div role="group" aria-label="Layout">
        <button type="button" aria-pressed={state.view === "cards"}
          onClick={() => handlers.onViewMode("cards")}>{t.cardsView}</button>
        <button type="button" aria-pressed={state.view === "table"}
          onClick={() => handlers.onViewMode("table")}>{t.tableView}</button>
      </div>
      <label>{t.searchNodes}
        <input {...askAnchor("dashboard", "dashboard.search")} aria-label={t.searchNodes} value={state.filter.search} placeholder={t.searchPlaceholder}
          autoComplete="off" onChange={event => handlers.onSearch(event.target.value)} /></label>
      <label>{t.filterState}
        <select {...askAnchor("dashboard", "dashboard.filter-state")} aria-label={t.filterState} value={state.filter.state}
          onChange={event => handlers.onStateFilter(event.target.value as FleetFilter["state"])}>
          <option value="all">{t.allStates}</option>
          <option value="online">{t.onlineOnly}</option>
          <option value="offline">{t.offlineOnly}</option>
          <option value="problems">{t.withProblems}</option>
        </select></label>
      <label>{t.filterTag}
        <select {...askAnchor("dashboard", "dashboard.filter-tag")} aria-label={t.filterTag} value={state.filter.tag}
          onChange={event => handlers.onTagFilter(event.target.value)}>
          <option value="">{t.allTags}</option>
          {state.tags.map(tag => <option key={tag} value={tag}>{tag}</option>)}
        </select></label>
      <p>{t.showingNodes(state.filtered.length, state.cards.length)}</p>
      {fleetRunEntry && <div className="admin-fleet-actions">
        <label>{t.fleetAction}
          <select {...askAnchor("dashboard", "fleet.run.action")} aria-label={t.fleetAction} value={state.fleetAction}
            onChange={event => handlers.onFleetAction(event.target.value)}>
            {fleetChoices.map(choice => <option key={choice} value={choice}>{choice}</option>)}
          </select></label>
        {state.filter.tag && <button type="button" disabled={state.busy}
          onClick={() => handlers.onFleetRun({ tag: state.filter.tag })}>{t.runOnTag(state.filter.tag)}</button>}
        {state.selectedNodes.length > 0 && <button type="button" disabled={state.busy}
          onClick={() => handlers.onFleetRun({ nodes: state.selectedNodes })}>{t.runOnSelected(state.selectedNodes.length)}</button>}
      </div>}
    </section>

    {state.filtered.length === 0 ? <p>{t.noMatchingNodes}</p>
      : state.view === "cards" || phone ? <section className="admin-node-cards" aria-label="Fleet cards">
        {state.filtered.map(card => <NodeCard key={card.id} card={card}
          points={nodeChartPoints(periodSeries[card.id] ?? [], state.metric)}
          metricLabel={metricLabel} compact={phone && state.view === "table"}
          canTag={canTag} busy={state.busy} handlers={handlers} />)}
      </section>
      : <table className="admin-fleet-table">
        <thead><tr>
          <th>Select</th>
          <th>Node</th>
          <th>State</th>
          <th>{t.servedModel}</th>
          <th>{t.sessionsInUse}</th>
          <th>{t.memory}</th>
          <th>{t.gpu}</th>
          <th>{t.temperature}</th>
          <th>{t.version}</th>
          <th>{t.lastBackup}</th>
          <th>{t.bridges}</th>
          <th>{t.tags}</th>
          <th>{metricLabel}</th>
        </tr></thead>
        <tbody>{state.filtered.map(card => {
          const statusText = card.status === "loading" || card.status === "slow" ? t.slowNode : card.up ? t.up : t.down;
          const points = nodeChartPoints(periodSeries[card.id] ?? [], state.metric);
          return <tr key={card.id} data-node={card.id} data-status={card.status}>
            <td><input {...askAnchor("dashboard", "dashboard.select-node", card.id)} type="checkbox" aria-label={t.selectNode(card.name)}
              checked={state.selectedNodes.includes(card.id)}
              onChange={() => handlers.onToggleSelect(card.id)} /></td>
            <th scope="row">{card.name} ({card.role === "primary" ? t.primaryRole : t.memberRole})
              {!card.paired && <div>{t.unpairedNotice}: <code>{t.unpairedCommand(card.name)}</code></div>}</th>
            <td {...askAnchor("dashboard", "fact.dashboard.state", card.id)}>{statusText}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.served-model", card.id)}>{card.model ?? t.noModel}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.sessions", card.id)}>{card.sessions}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.memory", card.id)}>{t.memoryValue(card.memory.usedGb, card.memory.totalGb)}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.gpu", card.id)}>{t.gpuValue(card.gpu.name, card.gpu.inUse)}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.temperature", card.id)}>{t.temperatureValue(card.temperatureC)}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.version", card.id)}>{card.version}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.last-backup", card.id)}>{t.backupValue(card.lastBackup.state, card.lastBackup.when)}</td>
            <td {...askAnchor("dashboard", "fact.dashboard.bridges", card.id)}>{formatBridges(card.bridges)}</td>
            <td><TagControls card={card} canTag={canTag} busy={state.busy}
              onTagSet={handlers.onTagSet} onTagRemove={handlers.onTagRemove} /></td>
            <td><Sparkline width={84} height={24} points={points}
              label={t.nodeChartLabel(card.name, metricLabel)} /></td>
          </tr>;
        })}</tbody>
      </table>}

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

    {state.pending && <Confirmation action={state.pending.action} inputs={state.pending.request.inputs}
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
  const dashboardActions = transport.catalogue(node.id).filter(action => action.area === "dashboard");
  const jobsCount = transport.nodes.reduce((sum, item) => sum + transport.jobs(item.id).length, 0);
  const handlers: DashboardHandlers = {
    retryFleet: () => { void controller.load(); },
    onViewMode: mode => controller.setViewMode(mode),
    onSearch: search => controller.setSearch(search),
    onStateFilter: filterState => controller.setStateFilter(filterState),
    onTagFilter: tag => controller.setTagFilter(tag),
    onMetric: metric => controller.setMetric(metric),
    onPeriod: period => { void controller.setPeriod(period); },
    onToggleSelect: nodeId => controller.toggleSelectNode(nodeId),
    onFleetAction: actionId => controller.setFleetAction(actionId),
    onFleetRun: scope => { controller.requestFleetRun(scope, node.id); },
    onFix: problemId => { controller.requestFix(problemId, node.id); },
    onTagSet: (nodeId, tag) => { controller.requestTagSet(nodeId, tag, node.id); },
    onTagRemove: (nodeId, tag) => { controller.requestTagRemove(nodeId, tag, node.id); },
    onConfirmPending: proof => { void controller.confirmPending(proof, openJob); },
    onCancelPending: () => controller.cancelPending(),
    onCloseOnce: () => controller.closeOnce(),
    openArea,
  };
  return <DashboardView {...{ state, node, session, phone, primaryCatalogue, jobsCount, dashboardActions, transport, openJob, handlers }} />;
}
