import { useEffect, useState } from "react";
import { ActionForm } from "../../ActionForm";
import { en } from "../../english";
import { startFailureOf } from "./startFailure";
import { StartRecovery } from "./StartRecovery";
import { parseRequests, readPercent, type RequestView } from "./requests";
import type { AdminTransport, Inputs, NodeInfo, Request, Session } from "../../transport";

const refreshMs = 15_000;
const tailLines = 30;

function count(value: unknown): string {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? value.toLocaleString("en", { maximumFractionDigits: 1 }) : en.serverUnavailable;
}

function gib(value: unknown): string {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? en.serverGiB(count(value / 2 ** 30)) : en.serverUnavailable;
}

function asFields(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

export function RequestsView({ view }: { view: RequestView }) {
  return <>
    <h3>{en.serverRequests}</h3>
    {view.residents === undefined && view.waiting === undefined ? <p>{en.serverUnavailable}</p>
      : <p>{en.serverRequestsCounts(count(view.residents), count(view.waiting))}</p>}
    {!view.perRequest ? <p>{en.serverRequestsCountsOnly}</p>
      : view.rows.length === 0 ? <p>{en.serverNoRequests}</p>
      : <ul aria-label={en.serverRequests}>{view.rows.map(r => <li key={r.id}>
        {r.id}: {en.serverReading(count(r.readDone), count(r.readTotal), readPercent(r))}, {en.serverCached} {count(r.cached)},
        {" "}{en.serverGenerated} {count(r.generated)}{r.waitMs > 0 ? `, ${en.serverWaited(count(r.waitMs / 1000))}` : ""}
        {r.reason ? `, ${en.serverReasons[r.reason]}` : ""}</li>)}</ul>}
  </>;
}

const eventLabels = new Map([
  ["start", en.serverStarted], ["stop", en.serverStopped], ["restart", en.serverRestarted],
  ["oom", en.serverOutOfMemory], ["die", en.serverExited],
]);

export function ServerPage({ node, session, transport, openJob }: {
  node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void;
}) {
  const [status, setStatus] = useState<Record<string, unknown>>();
  const [events, setEvents] = useState<string[]>();
  const [snapshot, setSnapshot] = useState<{ node: string; logs?: Record<string, unknown> }>();
  const logs = snapshot?.node === node.id ? snapshot.logs : undefined;
  const failure = startFailureOf(logs);
  useEffect(() => {
    let active = true;
    let timer: ReturnType<typeof setTimeout>;
    async function refresh() {
      const [summary, logs] = await Promise.allSettled([
        transport.read(node.id, "status", {}),
        transport.read(node.id, "server.logs", { lines: tailLines }),
      ]);
      if (!active) return;
      setStatus(summary.status === "fulfilled" ? asFields(summary.value) : undefined);
      setSnapshot({ node: node.id, logs: logs.status === "fulfilled" ? asFields(logs.value) : undefined });
      const tail = logs.status === "fulfilled" ? asFields(logs.value)?.events : undefined;
      setEvents(Array.isArray(tail) ? tail.slice(-tailLines).filter(event => eventLabels.has(event)) : undefined);
      timer = setTimeout(() => void refresh(), refreshMs);
    }
    void refresh();
    return () => { active = false; clearTimeout(timer); };
  }, [node.id, transport]);

  const holders = Array.isArray(status?.holders) ? status.holders.slice(0, 128).filter(
    name => typeof name === "string" && /^[A-Za-z0-9._-]{1,32}$/.test(name),
  ) : undefined;
  const recentErrors = events?.filter(event => event === "oom" || event === "die").slice(-5);
  const freePages = count(status?.kv_pages_free);
  const totalPages = count(status?.kv_pages_total);
  const pagePool = freePages === en.serverUnavailable || totalPages === en.serverUnavailable
    ? en.serverUnavailable : en.serverPoolFree(freePages, totalPages);
  const requests = parseRequests(status);
  const actions = transport.catalogue(node.id);
  const port = status?.port;
  const hasPort = typeof port === "number" && Number.isInteger(port) && port >= 1024 && port <= 65535;
  const withPort = (inputs: Inputs): Inputs => hasPort && inputs.port === undefined ? { ...inputs, port } : inputs;
  const withConfiguredPort = (request: Request): Request => ({ ...request, inputs: withPort(request.inputs) });
  const lifecycle: AdminTransport = {
    ...transport,
    run: (request, token) => transport.run(withConfiguredPort(request), token),
    stepUp: (request, proof) => transport.stepUp(withConfiguredPort(request), proof),
  };
  const configured = (id: string) => {
    const action = hasPort ? actions.find(action => action.id === id) : undefined;
    return action && { ...action, effect: (name: string, inputs: Inputs) => action.effect(name, withPort(inputs)),
      command: (inputs: Inputs) => action.command(withPort(inputs)) };
  };
  const start = configured("server.start");
  const stop = configured("server.stop");

  return <>
    <section aria-label={en.modelServer}>
      <h2>{en.modelServer}</h2>
      <dl>
        <dt>{en.serverHealth}</dt><dd>{status?.health === "ok" ? en.online : status?.health === "degraded"
          ? en.serverDegraded : status?.health === "down" ? en.offline : en.serverUnavailable}</dd>
        <dt>{en.serverSessions}</dt><dd>{count(status?.sessions)}</dd>
        <dt>{en.serverHolders}</dt><dd>{holders ? holders.join(", ") || en.serverNone : en.serverUnavailable}</dd>
        <dt>{en.serverThroughput}</dt><dd>{count(status?.tokens_per_sec)}</dd>
        <dt>{en.serverMemory}</dt><dd>{gib(status?.mem_available_bytes)}</dd>
        <dt>{en.serverPool}</dt><dd>{pagePool}</dd>
        <dt>{en.serverQueue}</dt><dd>{count(status?.queue)}</dd>
        <dt>{en.serverErrors}</dt><dd>{recentErrors ? recentErrors.map(event => eventLabels.get(event)).join(", ") || en.serverNone : en.serverUnavailable}</dd>
      </dl>
      <RequestsView view={requests} />
      <h3>{en.serverLogTail}</h3>
      <pre tabIndex={0} aria-label={en.serverLogTail} style={{ maxBlockSize: "12rem", overflow: "auto" }}>
        {events ? events.map(event => eventLabels.get(event)).join("\n") || en.serverNone : en.serverUnavailable}
      </pre>
    </section>
    {start ? <>
      <ActionForm key={`start-${port}`} action={start} {...{ node, session, openJob }} transport={lifecycle} />
      <ActionForm key={`restart-${port}`} action={{ ...start, label: en.restartServer, effect: en.restartEffect }}
        {...{ node, session, openJob }} transport={lifecycle} />
    </> : <>
      <button disabled>{en.startServer}</button>
      <button disabled>{en.restartServer}</button>
    </>}
    <StartRecovery failedContext={logs?.failed_context} {...{ failure, status, start, node, session, openJob }} transport={lifecycle} />
    {stop ? <ActionForm key={`stop-${port}`} action={stop} {...{ node, session, openJob }} transport={lifecycle} /> : <button disabled>{en.stop}</button>}
    {(!start || !stop) && <p>{en.serverControlsUnavailable}</p>}
  </>;
}
