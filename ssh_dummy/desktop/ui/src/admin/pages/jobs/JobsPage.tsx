import { askAnchor } from "../../ask/anchors";
import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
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

function logDigest(lines: readonly string[]): string {
  let hash = 0x811c9dc5;
  for (const line of lines) {
    for (let i = 0; i < line.length; i += 1) {
      hash ^= line.charCodeAt(i);
      hash = Math.imul(hash, 0x01000193);
    }
    hash ^= 0x0a;
    hash = Math.imul(hash, 0x01000193);
  }
  return `${lines.length}:${(hash >>> 0).toString(16)}`;
}

export function jobsSnapshotKey(transport: AdminTransport): string {
  return transport.nodes
    .flatMap(item => transport.jobs(item.id))
    .map(job =>
      `${job.id}:${job.state}:${job.progress ?? ""}:${job.stage ?? ""}:${job.summary ?? ""}:${job.cancelError ?? ""}:${logDigest(job.log)}:${job.wholeLog ?? ""}`,
    )
    .join("|");
}

export function restoreJobsDrawerFocus(opener: HTMLElement | null, closedJobId: string): void {
  if (typeof document === "undefined") return;
  if (opener && opener.isConnected) {
    opener.focus();
    if (document.activeElement === opener) return;
  }
  if (/^[0-9a-zA-Z_-]+$/.test(closedJobId)) {
    const byId = document.querySelector<HTMLElement>(
      `[data-admin-control="job-open-${closedJobId}"]`,
    );
    if (byId && byId.isConnected) {
      byId.focus();
      if (document.activeElement === byId) return;
    }
  }
  const table = document.querySelector<HTMLElement>('[data-admin-control="jobs-table"]');
  if (table && table.isConnected) {
    table.focus();
    return;
  }
  const section = document.querySelector<HTMLElement>(".admin-jobs-page");
  if (section && section.isConnected) {
    section.focus();
    return;
  }
  // The route left Jobs with the drawer open: the new area's heading is where reading starts.
  // A drawer an action opened elsewhere has already given focus back to its button; leave it there.
  const placed = document.activeElement && document.activeElement !== document.body
    && document.activeElement !== document.documentElement;
  const heading = document.querySelector<HTMLElement>(".admin-shell main h1");
  if (heading && !placed) {
    heading.tabIndex = -1;
    heading.focus();
  }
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
  openJob(id: string, opener?: HTMLElement | null): void;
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

  const bootstrapLocked = transport.idleLock?.().bootstrap === true;

  useEffect(() => {
    if (!transport.refreshJobs || bootstrapLocked) return;
    let active = true;
    setError("");
    void transport.refreshJobs().catch(() => {
      if (active) setError(t.loadFailed);
    });
    return () => { active = false; };
  }, [transport, node.id, bootstrapLocked]);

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

  return <section className="admin-jobs-page" aria-label={t.title} tabIndex={-1}>
    <div className="admin-jobs-toolbar">
      <label>{t.filterLabel}{" "}
        <select
          {...askAnchor("jobs", "jobs.filter-state")} data-admin-control="jobs-filter-state"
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
          {...askAnchor("jobs", "jobs.scope")} data-admin-control="jobs-scope"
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
      <table className="admin-jobs-table" data-admin-control="jobs-table" tabIndex={-1}>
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
                  onClick={event => openJob(job.id, event.currentTarget)}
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
  openJob(id: string, opener?: HTMLElement | null): void;
}) {
  const [pendingRetry, setPendingRetry] = useState<{ action: Action; request: Request; stepUp: boolean }>();
  const [retrying, setRetrying] = useState(false);
  const [retryError, setRetryError] = useState("");
  const drawerBodyRef = useRef<HTMLDivElement>(null);
  const cancelInitiatedRef = useRef(false);
  const trackedJobIdRef = useRef(job.id);
  if (trackedJobIdRef.current !== job.id) {
    trackedJobIdRef.current = job.id;
    cancelInitiatedRef.current = false;
  }

  useEffect(() => {
    if (typeof document === "undefined") return;
    const body = drawerBodyRef.current;
    if (!body || !body.isConnected) return;
    const dialogEl = body.closest("dialog");
    if (dialogEl && dialogEl.contains(document.activeElement)) return;
    const firstButton = body.querySelector<HTMLButtonElement>("button:not(:disabled)");
    firstButton?.focus();
  }, []);

  useEffect(() => {
    if (cancelInitiatedRef.current && job.state === "cancelled") {
      cancelInitiatedRef.current = false;
      close();
    }
  }, [job.state, close]);

  const locked = transport.idleLock?.().locked === true;

  useEffect(() => {
    if (!transport.readJob || locked) return;
    let active = true;
    void transport.readJob(job.id).catch(() => {});
    if (!isJobActive(job.state)) return () => { active = false; };
    const timer = window.setInterval(() => {
      if (active && !transport.idleLock?.().locked) {
        void transport.readJob!(job.id).catch(() => {});
      }
    }, 2000);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [transport, job.id, job.state, locked]);

  const handleCancel = () => {
    cancelInitiatedRef.current = true;
    if (transport.cancelJob) {
      void transport.cancelJob(job.id).catch(() => {
        cancelInitiatedRef.current = false;
      });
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
    if (!job.action || !job.inputs || retrying) return;
    const inputs = job.inputs;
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
      <div
        ref={drawerBodyRef}
        onKeyDown={event => {
          if (event.key === "Escape" && !pendingRetry) {
            event.preventDefault();
            event.stopPropagation();
            close();
          }
        }}
      >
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
      <pre data-admin-control="job-log">{job.log.length ? job.log.join("\n") : job.wholeLog ? t.noLogKept : t.noLogYet}</pre>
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
