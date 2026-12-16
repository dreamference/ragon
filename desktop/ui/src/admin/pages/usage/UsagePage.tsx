import { useState } from "react";
import { formatAdminNumber } from "../../../i18n";
import type { AdminTransport } from "../../transport";
import { usageText as t } from "./text";
import { countColumns, groupings, loadUsage, toCsv, totals, validPeriod, type Grouping, type UsageRow } from "./usage";

const headers = () => ({ key: t.key, devices: t.devices, sessions: t.sessions, tokens: t.tokens, keys: t.keys });
const label = (grouping: Grouping): string => ({ user: t.by_user, group: t.by_group, day: t.by_day })[grouping];

export function UsageTable({ rows }: { rows: UsageRow[] }) {
  if (!rows.length) return <p>{t.none}</p>;
  const sum = totals(rows);
  return <table><thead><tr><th>{t.key}</th>{countColumns.map(c => <th key={c}>{headers()[c]}</th>)}</tr></thead>
    <tbody>{rows.map(r => <tr key={r.key}><th scope="row">{r.key}</th>{countColumns.map(c => <td key={c}>{formatAdminNumber(r[c])}</td>)}</tr>)}</tbody>
    <tfoot><tr><th scope="row">{t.total}</th>{countColumns.map(c => <td key={c}>{formatAdminNumber(sum[c])}</td>)}</tr></tfoot></table>;
}

export function UsagePage({ transport, node, today = new Date().toISOString().slice(0, 10), download }: {
  transport: AdminTransport; node: string; today?: string; download?(name: string, csv: string): void;
}) {
  const [query, setQuery] = useState({ from: today, to: today, by: "user" as Grouping });
  const [rows, setRows] = useState<UsageRow[] | null>(null);
  const [error, setError] = useState("");
  const ok = validPeriod(query);
  const show = async () => {
    setError("");
    try { setRows(await loadUsage(transport, node, query)); } catch { setRows(null); setError(t.failed); }
  };
  return <section aria-label={t.title}><h2>{t.title}</h2><p>{t.countsOnly}</p>
    <label>{t.from} <input type="date" value={query.from} onChange={e => setQuery({ ...query, from: e.target.value })} /></label>
    <label>{t.to} <input type="date" value={query.to} onChange={e => setQuery({ ...query, to: e.target.value })} /></label>
    <label>{t.by} <select value={query.by} onChange={e => setQuery({ ...query, by: e.target.value as Grouping })}>
      {groupings.map(g => <option key={g} value={g}>{label(g)}</option>)}</select></label>
    <button disabled={!ok} onClick={show}>{t.apply}</button>
    <button disabled={!rows?.length} onClick={() => rows && download?.(`usage-${query.from}-${query.to}-${query.by}.csv`, toCsv(rows, headers()))}>{t.export}</button>
    {!ok && <p role="alert">{t.badPeriod}</p>}
    {error && <p role="alert">{error}</p>}
    {rows && <UsageTable rows={rows} />}</section>;
}
