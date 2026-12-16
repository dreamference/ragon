import { useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { Confirmation, Dialog, submit } from "../../ActionForm";
import { inputRisk, needsStepUp, type Action, type AdminTransport, type Job, type NodeInfo, type Request, type Session } from "../../transport";
import { jobsText as t } from "./english";
import {
  filterAndSortJobs,
  isJobActive,
  isJobCancellable,
  isJobRetryable,
  type JobsScope,
  type JobsStateFilter,
} from "./jobs";

const noopSubscribe = () => () => {};

export function jobsSnapshotKey(transport: AdminTransport): string {
  return transport.nodes
    .flatMap(item => transport.jobs(item.id))
    .map(job =>
      `${job.id}:${job.state}:${job.progress ?? ""}:${job.stage ?? ""}:${job.summary ?? ""}:${job.cancelError ?? ""}:${job.log.length}`,
    )
    .join("|");
}

function outcomeSummary(job: Job): string {
  if (job.progress !== undefined && isJobActive(job.state)) {
    return t.progressText(job.progress, job.stage);
  }
  return job.summary ?? job.error ?? job.stage ?? "—";
}

export function JobsPage({ node, transport, openJob }: {
  node: NodeInfo;
  session: Session;
  transport: AdminTransport;
  openJob(id: string): void;
}) {
  const [filter, setFilter] = useState<JobsStateFilter>("all");
  const [scope, setScope] = useState<JobsScope>("node");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const subscribe = useMemo(() => transport.watchJobs ?? noopSubscribe, [transport]);
  const snap = useSyncExternalStore(
    subscribe,
    () => jobsSnapshotKey(transport),
    () => jobsSnapshotKey(transport),
  );
  void snap;

  useEffect(() => {
    if (!transport.refreshJobs) return;
    let active = true;
    setError("");
    void transport.refreshJobs().catch(() => {
      if (active) setError(t.loadFailed);
    });
    return () => { active = false; };
  }, [transport, node.id]);

  const rawItems = scope === "fleet"
    ? transport.nodes.flatMap(item => transport.jobs(item.id))
    : transport.jobs(node.id);
  const items = filterAndSortJobs(rawItems, filter);
  const nodeName = (id: string) => transport.nodes.find(item => item.id === id)?.name ?? id;

  const refreshNow = async () => {
    if (!transport.refreshJobs) return;
    setBusy(true);
    setError("");
    try {
      await transport.refreshJobs();
    } catch {
      setError(t.loadFailed);
    } finally {
      setBusy(false);
    }
  };

  return <section className="admin-jobs-page" aria-label={t.title}>
    <div className="admin-jobs-toolbar">
      <label>{t.filterLabel}{" "}
        <select
          data-admin-control="jobs-filter-state"
          value={filter}
          onChange={event => setFilter(event.target.value as JobsStateFilter)}
        >
          <option value="all">{t.filterAll}</option>
          <option value="active">{t.filterActive}</option>
          <option value="completed">{t.filterCompleted}</option>
        </select>
      </label>
      {transport.nodes.length > 1 && <label>{t.scopeLabel}{" "}
        <select
          data-admin-control="jobs-scope"
          value={scope}
          onChange={event => setScope(event.target.value as JobsScope)}
        >
          <option value="node">{t.scopeNode(node.name)}</option>
          <option value="fleet">{t.scopeFleet}</option>
        </select>
      </label>}
      {transport.refreshJobs && <button
        type="button"
        data-admin-control="jobs-refresh"
        disabled={busy}
        onClick={() => void refreshNow()}
      >
        {busy ? t.refreshing : t.refresh}
      </button>}
    </div>
    {error && <p role="alert">{error}</p>}
    {rawItems.length === 0 ? (
      <p data-admin-control="jobs-empty">{t.emptyNode}</p>
    ) : items.length === 0 ? (
      <p data-admin-control="jobs-empty-filter">{t.emptyFiltered}</p>
    ) : (
      <table className="admin-jobs-table" data-admin-control="jobs-table">
        <thead>
          <tr>
            <th>{t.colAction}</th>
            <th>{t.colNode}</th>
            <th>{t.colState}</th>
            <th>{t.colStarted}</th>
            <th>{t.colOutcome}</th>
            <th>{t.colDetails}</th>
          </tr>
        </thead>
        <tbody>
          {items.map(job => (
            <tr key={job.id} data-job-id={job.id} data-job-state={job.state}>
              <td>{job.label}</td>
              <td>{nodeName(job.node)}</td>
              <td>{t.states[job.state]}</td>
              <td>{job.started ?? "—"}</td>
              <td>{outcomeSummary(job)}</td>
              <td>
                <button
                  type="button"
                  data-admin-control={`job-open-${job.id}`}
                  onClick={() => openJob(job.id)}
                >
                  {t.openDetails}
                </button>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    )}
  </section>;
}

export function JobDrawer({ job, node, session, transport, close, openJob }: {
  job: Job;
  node: NodeInfo;
  session: Session;
  transport: AdminTransport;
  close(): void;
  openJob(id: string): void;
}) {
  const [pendingRetry, setPendingRetry] = useState<{ action: Action; request: Request; stepUp: boolean }>();
  const [retrying, setRetrying] = useState(false);
  const [retryError, setRetryError] = useState("");

  useEffect(() => {
    if (!transport.readJob) return;
    let active = true;
    void transport.readJob(job.id).catch(() => {});
    if (!isJobActive(job.state)) return () => { active = false; };
    const timer = window.setInterval(() => {
      if (active) void transport.readJob!(job.id).catch(() => {});
    }, 2000);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [transport, job.id, job.state]);

  const handleCancel = () => {
    if (transport.cancelJob) {
      void transport.cancelJob(job.id).catch(() => {});
    } else {
      transport.cancel(job.id);
    }
  };

  const executeRetry = async (request: Request, catalogueAction?: Action, proof?: string) => {
    setPendingRetry(undefined);
    setRetrying(true);
    setRetryError("");
    try {
      const answer = await submit(transport, request, proof);
      if (needsStepUp(answer)) {
        if (proof !== undefined || !catalogueAction) throw new Error(t.retryFailed);
        setPendingRetry({ action: catalogueAction, request, stepUp: true });
        return;
      }
      if (answer.ok === false) {
        setRetryError(answer.summary || t.retryFailed);
        return;
      }
      if (answer.job) {
        openJob(answer.job);
      }
    } catch {
      setRetryError(t.retryFailed);
    } finally {
      setRetrying(false);
    }
  };

  const handleRetryClick = () => {
    if (!job.action || retrying) return;
    const inputs = job.inputs ?? {};
    const request: Request = { node: job.node, action: job.action, inputs };
    const catalogueAction = transport.catalogue(job.node).find(item => item.id === job.action);
    if (catalogueAction) {
      const risk = inputRisk(catalogueAction, inputs);
      if (risk === "risky" || risk === "danger") {
        setPendingRetry({ action: catalogueAction, request, stepUp: false });
        return;
      }
    }
    void executeRetry(request, catalogueAction);
  };

  const canCancel = isJobCancellable(job);
  const showNoCancel = (job.state === "queued" || job.state === "running") && !canCancel;
  const canRetryJob = isJobRetryable(job);

  return <>
    <Dialog drawer title={t.drawerTitle} close={close}>
      <h3>{t.headingOnNode(job.label, node.name)}</h3>
      <dl className="admin-job-meta">
        <dt>{t.fieldState}</dt><dd>{t.states[job.state]}</dd>
        <dt>{t.fieldNode}</dt><dd>{node.name}</dd>
        {job.started && <><dt>{t.fieldStarted}</dt><dd>{job.started}</dd></>}
        {job.ended && <><dt>{t.fieldEnded}</dt><dd>{job.ended}</dd></>}
        {job.admin && <><dt>{t.fieldStartedBy}</dt><dd>{job.admin}</dd></>}
        {job.progress !== undefined && (
          <><dt>{t.fieldProgress}</dt><dd>{t.progressText(job.progress, job.stage)}</dd></>
        )}
        {job.progress === undefined && job.stage && (
          <><dt>{t.fieldProgress}</dt><dd>{job.stage}</dd></>
        )}
        {(job.summary || job.error) && (
          <><dt>{t.fieldResult}</dt><dd>{job.summary ?? job.error}</dd></>
        )}
      </dl>
      {job.state === "cancelling" && (
        <p role="status" data-admin-control="job-cancelling-status">{t.cancellingNotice}</p>
      )}
      {job.cancelError && (
        <p role="alert" data-admin-control="job-cancel-error">{job.cancelError}</p>
      )}
      {showNoCancel && <p>{t.noCancelReason}</p>}
      <h4>{t.logHeading}</h4>
      <pre data-admin-control="job-log">{job.log.length ? job.log.join("\n") : t.noLogYet}</pre>
      {retryError && <p role="alert" data-admin-control="job-retry-error">{retryError}</p>}
      <div className="admin-job-actions">
        {canCancel && !job.cancelError && (
          <button
            type="button"
            data-admin-control="job-cancel"
            onClick={handleCancel}
          >
            {t.cancelJob}
          </button>
        )}
        {canCancel && job.cancelError && (
          <button
            type="button"
            data-admin-control="job-cancel-retry"
            onClick={handleCancel}
          >
            {t.retryCancel}
          </button>
        )}
        {canRetryJob && (
          <button
            type="button"
            data-admin-control="job-retry"
            disabled={retrying}
            onClick={handleRetryClick}
          >
            {retrying ? t.retryingJob : t.retryJob}
          </button>
        )}
        <button type="button" data-admin-control="job-drawer-close" onClick={close}>
          {t.close}
        </button>
      </div>
    </Dialog>
    {pendingRetry && (
      <Confirmation
        action={pendingRetry.action}
        inputs={pendingRetry.request.inputs}
        node={node}
        accounts={session.accounts}
        stepUp={pendingRetry.stepUp}
        close={() => setPendingRetry(undefined)}
        confirm={proof =>
          void executeRetry(
            pendingRetry.request,
            pendingRetry.action,
            pendingRetry.stepUp || inputRisk(pendingRetry.action, pendingRetry.request.inputs) === "danger"
              ? proof
              : undefined,
          )
        }
      />
    )}
  </>;
}
