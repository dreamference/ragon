import { useCallback, useEffect, useRef, useState } from "react";
import { askAnchor } from "../../ask/anchors";
import { formatAdminNumber, formatDateTime } from "../../../i18n";
import { AdminAnswerError, type AdminTransport } from "../../transport";
import { Sparkline } from "../dashboard/Sparkline";
import { durationText, readingText, tracesText as t } from "./text";
import { CHARTS, MAX_INDENT, TRACE_DAYS, chartOf, parseOverview, parseTrace, type Overview, type Trace, type TraceRoot } from "./traces";

const time = (ms: number) => formatDateTime(ms, { dateStyle: "medium", timeStyle: "medium" });
const duration = (ns: number | null) => (ns === null ? t.notRecorded : durationText(ns));
const failed = (outcome: string | null) => outcome !== null && outcome !== "ok" && outcome !== "cancelled";
/** The names are the closed lists of the record schema, shown as they are written. */
const Outcome = ({ of }: { of: Pick<TraceRoot, "outcome" | "errorKind"> }) =>
  <>{of.outcome === null ? t.notRecorded : failed(of.outcome) ? <strong>{of.outcome}</strong> : of.outcome}{of.errorKind && <> · <code>{of.errorKind}</code></>}</>;

export function TraceView({ trace }: { trace: Trace }) {
  const shown = trace.spans.filter(span => !span.missing).length;
  return <section aria-label={t.traceTitle(time(trace.startMs))}>
    <h2>{t.traceTitle(time(trace.startMs))}</h2>
    <dl>
      <dt>{t.traceId}</dt><dd><code>{trace.id}</code></dd>
      <dt>{t.firstWord}</dt><dd>{duration(trace.firstWordNs)}</dd>
      <dt>{t.engineFirstToken}</dt><dd>{duration(trace.engineFirstTokenNs)}</dd>
      <dt>{t.queueWait}</dt><dd>{duration(trace.queueWaitNs)}</dd>
    </dl>
    {shown < trace.total && <p>{t.cut(shown, trace.total)}</p>}
    <table><thead><tr><th>{t.service}</th><th>{t.what}</th><th>{t.offset}</th><th>{t.duration}</th><th>{t.result}</th><th>{t.attempt}</th></tr></thead>
      <tbody>{trace.spans.map((span, index) => {
        const indent = { paddingInlineStart: `${Math.min(span.depth, MAX_INDENT) * 1.25 + 0.5}em` };
        return span.missing
          ? <tr key={index} data-trace-span="missing"><th scope="row" style={indent}>{t.missing}</th><td colSpan={5}>{t.missingWhy}</td></tr>
          : <tr key={index} data-trace-span={failed(span.outcome) ? "failed" : "recorded"}>
            <th scope="row" style={indent}>{span.component}</th><td><code>{span.operation}</code></td><td>+{durationText(span.offsetNs)}</td>
            <td>{duration(span.durationNs)}</td><td><Outcome of={span} /></td><td>{span.attempt === null ? "" : formatAdminNumber(span.attempt)}</td></tr>;
      })}</tbody></table>
  </section>;
}

export function TraceOverview({ overview, open }: { overview: Overview; open(id: string): void }) {
  const dropped = Object.entries(overview.dropped);
  return <>
    {overview.traces.length === 0 ? <p>{t.none}</p> : <>
      <p>{t.listed(overview.traces.length, overview.total)}</p>
      <table {...askAnchor("traces", "fact.traces.list")}><thead><tr><th>{t.started}</th><th>{t.what}</th><th>{t.duration}</th><th>{t.firstWord}</th><th>{t.result}</th><th>{t.errors}</th><th>{t.retries}</th><th>{t.spans}</th></tr></thead>
        <tbody>{overview.traces.map(trace => <tr key={trace.id}>
          <th scope="row"><button type="button" data-ask-part="fact.traces.list" data-admin-control="traces.open" onClick={() => open(trace.id)}>{time(trace.startMs)}</button></th>
          <td>{trace.root ? <>{trace.root.component} · <code>{trace.root.operation}</code></> : t.noRoot}</td>
          <td>{duration(trace.root?.durationNs ?? null)}</td><td>{duration(trace.firstWordNs)}</td>
          <td>{trace.root ? <Outcome of={trace.root} /> : t.notRecorded}</td>
          <td>{formatAdminNumber(trace.errors)}</td><td>{formatAdminNumber(trace.retries)}</td><td>{formatAdminNumber(trace.spans)}</td></tr>)}</tbody></table>
    </>}
    <h2>{t.measures}</h2>
    {overview.nodeCharts === null && <p role="status">{t.noNode}</p>}
    <table><thead><tr><th>{t.measure}</th><th>{t.latest}</th><th>{t.course}</th></tr></thead>
      <tbody>{CHARTS.map(name => {
        const chart = chartOf(overview, name);
        return <tr key={name}><th scope="row">{t.charts[name]}</th>
          {chart ? <><td>{readingText(chart.points[chart.points.length - 1][1], chart.unit)}</td>
            <td><Sparkline points={chart.points.map(([, value]) => value)} label={t.charts[name]} /></td></>
            : <td colSpan={2}>{t.noSamples}</td>}</tr>;
      })}</tbody></table>
    <h2>{t.errorTable}</h2>
    {overview.errors.length === 0 ? <p>{t.noErrors}</p>
      : <table><thead><tr><th>{t.service}</th><th>{t.result}</th><th>{t.errorKind}</th><th>{t.count}</th></tr></thead>
        <tbody>{overview.errors.map(error => <tr key={`${error.component} ${error.outcome} ${error.errorKind}`}>
          <th scope="row">{error.component}</th><td>{error.outcome}</td><td>{error.errorKind === null ? "" : <code>{error.errorKind}</code>}</td>
          <td>{formatAdminNumber(error.count)}</td></tr>)}</tbody></table>}
    <h2>{t.store}</h2>
    <p>{t.written(overview.written)}</p>
    {dropped.length === 0 ? <p>{t.nothingDropped}</p>
      : <table><caption>{t.dropped}</caption><thead><tr><th>{t.reason}</th><th>{t.count}</th></tr></thead>
        <tbody>{dropped.map(([reason, n]) => <tr key={reason}><th scope="row"><code>{reason}</code></th><td>{formatAdminNumber(n)}</td></tr>)}</tbody></table>}
  </>;
}

/** The traces of the primary, whichever node is selected: only the primary keeps them. */
export function TracesPage({ transport }: { transport: AdminTransport }) {
  const [days, setDays] = useState<number>(TRACE_DAYS[0]);
  const [overview, setOverview] = useState<Overview | null>(null);
  const [trace, setTrace] = useState<Trace | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  // The answer of an earlier question never replaces the one asked last.
  const asked = useRef(0);
  const ask = useCallback(async <T,>(read: () => Promise<T>, show: (value: T) => void) => {
    const mine = ++asked.current;
    setBusy(true);
    setError("");
    try {
      const value = await read();
      if (mine === asked.current) show(value);
    } catch (caught) {
      if (mine === asked.current) setError(caught instanceof AdminAnswerError && caught.status === 404 ? t.gone : t.failed);
    } finally {
      if (mine === asked.current) setBusy(false);
    }
  }, []);
  const load = useCallback((period: number) =>
    ask(async () => parseOverview(await transport.traces?.(period)), value => { setOverview(value); setTrace(null); }), [ask, transport]);
  useEffect(() => { void load(TRACE_DAYS[0]); return () => { asked.current += 1; }; }, [load]);
  const open = (id: string) => void ask(async () => parseTrace(await transport.trace?.(id)), setTrace);
  return <section aria-label={t.heading}><p {...askAnchor("traces", "fact.traces.scope")}>{t.scope}</p>
    <label>{t.days} <select {...askAnchor("traces", "traces.days")} data-admin-control="traces.days" value={days}
      onChange={event => { const next = Number(event.target.value); setDays(next); void load(next); }}>
      {TRACE_DAYS.map(n => <option key={n} value={n}>{t.daysOf(n)}</option>)}</select></label>
    <button type="button" {...askAnchor("traces", "traces.refresh")} data-admin-control="traces.refresh" disabled={busy} onClick={() => void load(days)}>{t.load}</button>
    {busy && <p role="status">{t.loading}</p>}
    {error && <p role="alert">{error}</p>}
    {trace && <><button type="button" data-ask-part="fact.traces.list" data-admin-control="traces.back" onClick={() => { setTrace(null); setError(""); }}>{t.back}</button>
      <TraceView trace={trace} /></>}
    {!trace && overview && <TraceOverview overview={overview} open={open} />}
  </section>;
}
