import { useCallback, useEffect } from "react";
import { CheckStatus, useCheck, type CheckedValue, type CheckMode } from "../../CheckStatus";
import { ActionForm, NodeCommand } from "../../ActionForm";
import { nodeCommand } from "../../nodeCommands";
import { SERVER_REQUEST_COUNTS, SERVER_REQUEST_ROWS } from "../../../releaseSwitches";
import { formatAdminNumber } from "../../../i18n";
import { en } from "../../english";
import { startFailureOf, type StartFailure, type FailedStart } from "./startFailure";
import { maxRows, readShare, requestsOf, type RequestRow } from "./requests";
import { StartRecovery } from "./StartRecovery";
import type { AdminTransport, Inputs, NodeInfo, Request, Session } from "../../transport";

const refreshMs = 15_000;
const tailLines = 30;

interface ServerLogs { events: string[] | undefined; failure: StartFailure | undefined; attempt: FailedStart }

function count(value: unknown): string {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? formatAdminNumber(value, { maximumFractionDigits: 1 }) : en.serverUnavailable;
}

function gib(value: unknown): string {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? en.serverGiB(count(value / 2 ** 30)) : en.serverUnavailable;
}

function asFields(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

function requestText(row: RequestRow): string {
  const read = en.serverRequestRow(row.id, count(row.readDone), count(row.readTotal),
    formatAdminNumber(readShare(row), { style: "percent" }), count(row.cached), count(row.generated));
  return [read, row.waitMs > 0 ? en.serverRequestWaited(count(row.waitMs / 1000)) : "",
    row.reason ? en.serverRequestReasons[row.reason] : ""].filter(Boolean).join(", ");
}

function LiveRequests({ status }: { status: Record<string, unknown> | undefined }) {
  const { rows, more } = requestsOf(status);
  const active = count(status?.running), waiting = count(status?.queue);
  const noCounts = active === en.serverUnavailable && waiting === en.serverUnavailable;
  return <>
    <h3>{en.serverRequests}</h3>
    <p>{noCounts ? en.serverUnavailable : en.serverRequestCounts(active, waiting)}</p>
    {!rows ? status && <p>{en.serverRequestCountsOnly}</p>
      : rows.length === 0 ? <p>{en.serverNoRequests}</p>
      : <ul aria-label={en.serverRequests}>{rows.map(row => <li key={row.id}>{requestText(row)}</li>)}</ul>}
    {more && <p>{en.serverRequestsMore(count(maxRows))}</p>}
  </>;
}

function eventLabel(event: unknown): string | undefined {
  return event === "start" ? en.serverStarted
    : event === "stop" ? en.serverStopped
    : event === "restart" ? en.serverRestarted
    : event === "oom" ? en.serverOutOfMemory
    : event === "die" ? en.serverExited
    : undefined;
}

export function serverControlPort(summary: CheckedValue<Record<string, unknown>>): number | undefined {
  const port = summary.phase === "complete" ? summary.value?.port : undefined;
  return typeof port === "number" && Number.isInteger(port) && port >= 1024 && port <= 65535
    ? port : undefined;
}

/** The event tail and the last failed start. The node names a failed start even when it cannot read its events. */
export function serverLogsOf(reply: unknown): ServerLogs {
  const fields = asFields(reply);
  const failure = startFailureOf(fields);
  const events = Array.isArray(fields?.events)
    ? fields.events.slice(-tailLines).filter(event => eventLabel(event) !== undefined) : undefined;
  if (!events && !failure) throw new Error(en.serverUnavailable);
  const attempt: FailedStart = { failedPort: fields?.failed_port, failedContext: fields?.failed_context,
    failedSettings: fields?.failed_settings, minContext: fields?.min_context };
  return { events, failure, attempt };
}

/** The failure a retry may be offered for: only one a completed check reported. A failed or retrying read keeps the old log lines on screen. */
export function currentFailure(logs: CheckedValue<ServerLogs>): Pick<ServerLogs, "failure" | "attempt"> {
  return logs.phase === "complete" && logs.value ? logs.value : { failure: undefined, attempt: {} };
}

export function ServerPage({ node, session, transport, openJob }: {
  node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void;
}) {
  const { check: summary, run: runSummary } = useCheck<Record<string, unknown>>("pending");
  const { check: logs, run: runLogs } = useCheck<ServerLogs>("pending");
  const refreshSummary = useCallback((mode: CheckMode = "interactive") => runSummary(async () => {
    const fields = asFields(await transport.read(node.id, "status", {}));
    if (!fields || typeof fields.health !== "string") throw new Error(en.serverUnavailable);
    return fields;
  }, mode), [node.id, transport, runSummary]);
  const refreshLogs = useCallback((mode: CheckMode = "interactive") => runLogs(async () => {
    return serverLogsOf(await transport.read(node.id, "server.logs", { lines: tailLines }));
  }, mode), [node.id, transport, runLogs]);

  useEffect(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function refresh() {
      await Promise.all([refreshSummary("background"), refreshLogs("background")]);
      if (active) timer = setTimeout(() => void refresh(), refreshMs);
    }
    void refresh();
    return () => { active = false; clearTimeout(timer); };
  }, [refreshSummary, refreshLogs]);

  const status = summary.value;
  const events = logs.value?.events;
  const { failure, attempt } = currentFailure(logs);
  const holders = Array.isArray(status?.holders) ? status.holders.slice(0, 128).filter(
    name => typeof name === "string" && /^[A-Za-z0-9._-]{1,32}$/.test(name),
  ) : undefined;
  const recentErrors = events?.filter(event => event === "oom" || event === "die").slice(-5);
  const freePages = count(status?.kv_pages_free);
  const totalPages = count(status?.kv_pages_total);
  const pagePool = freePages === en.serverUnavailable || totalPages === en.serverUnavailable
    ? en.serverUnavailable : en.serverPoolFree(freePages, totalPages);
  const actions = transport.catalogue(node.id);
  const port = serverControlPort(summary);
  const withPort = (inputs: Inputs): Inputs => port !== undefined && inputs.port === undefined ? { ...inputs, port } : inputs;
  const withConfiguredPort = (request: Request): Request => ({ ...request, inputs: withPort(request.inputs) });
  const lifecycle: AdminTransport = {
    ...transport,
    run: (request, token) => transport.run(withConfiguredPort(request), token),
    stepUp: (request, proof) => transport.stepUp(withConfiguredPort(request), proof),
  };
  const configured = (id: string) => {
    const action = port !== undefined ? actions.find(action => action.id === id) : undefined;
    return action && { ...action, effect: (name: string, inputs: Inputs) => action.effect(name, withPort(inputs)),
      command: (inputs: Inputs) => action.command(withPort(inputs)) };
  };
  const start = configured("server.start");
  const stop = configured("server.stop");
  // The web server refuses `server.start` (nodeCommands.ts): the commands stand here whatever the node offers.
  const startCommand = nodeCommand({ id: "server.start" }, withPort({}));
  const startAction = { id: "server.start", area: "server" as const, label: en.startServer };
  // A retry names the failed attempt's port itself: the configured one is never filled in for it.
  const retryStart = start && actions.find(action => action.id === "server.start");

  return <>
    <section aria-label={en.modelServer}>
      <h2>{en.modelServer}</h2>
      <CheckStatus id="server-summary" check={summary} retry={refreshSummary} stale />
      <dl>
        <dt>{en.serverHealth}</dt><dd>{status?.health === "ok" ? en.online : status?.health === "degraded"
          ? en.serverDegraded : status?.health === "down" ? en.offline : en.serverUnavailable}</dd>
        <dt>{SERVER_REQUEST_COUNTS ? en.serverResidentSessions : en.serverSessions}</dt><dd>{count(status?.sessions)}</dd>
        {SERVER_REQUEST_COUNTS && <><dt>{en.serverActiveRequests}</dt><dd>{count(status?.running)}</dd></>}
        <dt>{en.serverHolders}</dt><dd>{holders ? holders.join(", ") || en.serverNone : en.serverUnavailable}</dd>
        <dt>{en.serverThroughput}</dt><dd>{count(status?.tokens_per_sec)}</dd>
        <dt>{en.serverMemory}</dt><dd>{gib(status?.mem_available_bytes)}</dd>
        <dt>{en.serverPool}</dt><dd>{pagePool}</dd>
        <dt>{en.serverQueue}</dt><dd>{count(status?.queue)}</dd>
        <dt>{en.serverErrors}</dt><dd>{recentErrors ? recentErrors.map(event => eventLabel(event)).join(", ") || en.serverNone : en.serverUnavailable}</dd>
      </dl>
      {SERVER_REQUEST_ROWS && <LiveRequests status={status} />}
      <h3>{en.serverLogTail}</h3>
      <CheckStatus id="server-events" check={logs} retry={refreshLogs} stale />
      <pre tabIndex={0} aria-label={en.serverLogTail} style={{ maxBlockSize: "12rem", overflow: "auto" }}>
        {events ? events.map(event => eventLabel(event)).join("\n") || en.serverNone : en.serverUnavailable}
      </pre>
    </section>
    {startCommand ? <>
      <NodeCommand action={startAction} node={node} command={startCommand} />
      <NodeCommand action={startAction} label={en.restartServer} node={node} unanchored
        command={`${startCommand.replace("server start", "server stop")} && ${startCommand}`} />
    </> : start ? <>
      <ActionForm key={`start-${port}`} action={start} {...{ node, session, openJob }} transport={lifecycle} />
      <ActionForm key={`restart-${port}`} action={{ ...start, label: en.restartServer, effect: en.restartEffect }}
        {...{ node, session, openJob }} transport={lifecycle} unanchored />
    </> : <>
      <button disabled>{en.startServer}</button>
      <button disabled>{en.restartServer}</button>
    </>}
    <StartRecovery {...{ failure, attempt, node, session, transport, openJob }} start={retryStart} />
    {stop ? <ActionForm key={`stop-${port}`} action={stop} {...{ node, session, openJob }} transport={lifecycle} /> : <button disabled>{en.stop}</button>}
    {((!start && !startCommand) || !stop) && <p>{en.serverControlsUnavailable}</p>}
  </>;
}
