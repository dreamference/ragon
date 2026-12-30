import { useState } from "react";
import { askAnchor } from "../../ask/anchors";
import { formatAdminNumber } from "../../../i18n";
import type { AdminTransport } from "../../transport";
import { usageText as t } from "./text";
import { countColumns, groupings, loadUsage, toCsv, totals, usageRowLabel, validPeriod, type Grouping, type UsageReport, type UsageRow } from "./usage";

const headers = () => ({ key: t.key, devices: t.devices, sessions: t.sessions, tokens: t.tokens, keys: t.keys });
const label = (grouping: Grouping): string => ({ user: t.by_user, group: t.by_group, day: t.by_day })[grouping];

export function UsageTable({ rows, by }: { rows: UsageRow[]; by?: Grouping }) {
  if (!rows.length) return <p>{t.none}</p>;
  const sum = totals(rows);
  return <table><thead><tr><th>{t.key}</th>{countColumns.map(c => <th key={c}>{headers()[c]}</th>)}</tr></thead>
    <tbody>{rows.map(r => <tr key={r.key}><th scope="row">{usageRowLabel(r.key, by)}</th>{countColumns.map(c => <td key={c}>{formatAdminNumber(r[c])}</td>)}</tr>)}</tbody>
    <tfoot><tr><th scope="row">{t.total}</th>{countColumns.map(c => <td key={c}>{formatAdminNumber(sum[c])}</td>)}</tr></tfoot></table>;
}

export function UsagePage({ transport, node, today = new Date().toISOString().slice(0, 10), download }: {
  transport: AdminTransport; node: string; today?: string; download?(name: string, csv: string): void;
}) {
  const [query, setQuery] = useState({ from: today, to: today, by: "user" as Grouping });
  const [report, setReport] = useState<UsageReport & { query: typeof query } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const ok = validPeriod(query);
  const show = async () => {
    if (busy) return;
    setBusy(true);
    setError("");
    try { setReport({ query, ...await loadUsage(transport, node, query) }); }
    catch { setReport(null); setError(t.failed); } finally { setBusy(false); }
  };
  return <section aria-label={t.title}><p>{t.scope}</p><p>{t.countsOnly}</p>
    <label>{t.from} <input {...askAnchor("usage", "node.user.usage.from")} data-admin-control="usage.from" type="date" value={query.from} onChange={e => setQuery({ ...query, from: e.target.value })} /></label>
    <label>{t.to} <input {...askAnchor("usage", "node.user.usage.to")} data-admin-control="usage.to" type="date" value={query.to} onChange={e => setQuery({ ...query, to: e.target.value })} /></label>
    <label>{t.by} <select {...askAnchor("usage", "node.user.usage.by")} data-admin-control="usage.by" value={query.by} onChange={e => setQuery({ ...query, by: e.target.value as Grouping })}>
      {groupings.map(g => <option key={g} value={g}>{label(g)}</option>)}</select></label>
    <button {...askAnchor("usage", "node.user.usage")} data-admin-control="usage.show" disabled={busy || !ok} onClick={show}>{t.apply}</button>
    <button {...askAnchor("usage", "usage.export")} data-admin-control="usage.export" disabled={busy || !report?.rows.length} onClick={() => report && download?.(`usage-${report.query.from}-${report.query.to}-${report.query.by}.csv`, toCsv(report.rows, { ...headers(), key: label(report.query.by) }, report.query.by))}>{t.export}</button>
    {!ok && <p role="alert">{t.badPeriod}</p>}
    {error && <p role="alert">{error}</p>}
    {report && <><h2>{t.period(report.query.from, report.query.to, label(report.query.by))}</h2>{report.since && <p role="status">{t.since(report.since)}</p>}<UsageTable rows={report.rows} by={report.query.by} /></>}</section>;
}
