import { useRef, useState } from "react";
import { CheckStatus, useCheck } from "../../CheckStatus";
import { askAnchor } from "../../ask/anchors";
import { validRange } from "./auditSource";
import { auditText as t } from "./auditText";
import { auditController, searched, type AuditSnapshot, type AuditLine, type AuditQuery, type AuditSource } from "./auditController";

/** `save` hands the file to the host (a download on the admin's machine); tests pass a recorder. */
export function AuditPage({ source, save, initial }: {
  source: AuditSource; save(name: string, text: string): void; initial?: Partial<AuditQuery> & { lines?: AuditLine[] };
}) {
  const [query, setQuery] = useState<AuditQuery>({ from: "", to: "", result: "any", ...initial });
  const { check, run: runCheck } = useCheck<AuditSnapshot>();
  const result = check.value ?? (initial?.lines && { lines: initial.lines, query });
  const lines = result?.lines;
  const attempted = useRef<AuditQuery>(query);
  const [note, setNote] = useState("");
  const set = (patch: Partial<AuditQuery>) => setQuery(previous => ({ ...previous, ...patch }));
  const nodeName = (id: string) => source.nodes.find(node => node.id === id)?.name ?? id;
  const run = auditController(source, save);
  function search(next: AuditQuery) {
    attempted.current = next;
    setNote("");
    return runCheck(async () => {
      const r = await run.search(next);
      if (!r.lines) throw new Error(r.note);
      setNote(r.note);
      return searched(check.value, next, r.lines)!;
    });
  }
  function exportResults() {
    if (!result) return;
    setNote(run.exportResults(result));
  }
  async function exportPeriod() { setNote((await run.exportPeriod(query)).note); }
  return <section className="admin-audit">
    <h2>{t.title}</h2>
    <form onSubmit={event => { event.preventDefault(); if (validRange(query.from, query.to)) void search(query); else setNote(t.badRange); }}>
      <label>{t.who}<input {...askAnchor("audit", "audit.search.who")} value={query.who ?? ""} autoComplete="off" onChange={e => set({ who: e.target.value || undefined })} /></label>
      <label>{t.what}<input {...askAnchor("audit", "audit.search.action")} value={query.action ?? ""} autoComplete="off" onChange={e => set({ action: e.target.value || undefined })} /></label>
      <label>{t.node}<select {...askAnchor("audit", "audit.search.node")} aria-label={t.node} value={query.node ?? ""} onChange={e => set({ node: e.target.value || undefined })}>
        <option value="">{t.anyNode}</option>{source.nodes.map(n => <option key={n.id} value={n.id}>{n.name}</option>)}</select></label>
      <label>{t.from}<input {...askAnchor("audit", "audit.search.from")} type="date" required value={query.from} onChange={e => set({ from: e.target.value })} /></label>
      <label>{t.to}<input {...askAnchor("audit", "audit.search.to")} type="date" required value={query.to} onChange={e => set({ to: e.target.value })} /></label>
      <label>{t.result}<select {...askAnchor("audit", "audit.search.result")} aria-label={t.result} value={query.result} onChange={e => set({ result: e.target.value as AuditQuery["result"] })}>
        {(Object.keys(t.results) as (keyof typeof t.results)[]).map(r => <option key={r} value={r}>{t.results[r]}</option>)}</select></label>
      <button data-admin-control="audit.search">{t.search}</button>
      {validRange(query.from, query.to) && <p>{t.periodScope(query.from, query.to)}</p>}
      <button data-admin-control="audit.export-period" disabled={!validRange(query.from, query.to)} type="button" onClick={() => void exportPeriod()}>{t.exportPeriod}</button>
    </form>
    <p {...askAnchor("audit", "fact.audit.retention")}>{t.retention}</p>
    <CheckStatus id="audit-search" check={check} failure={t.failed} retry={() => void search(attempted.current)} stale />
    {note && <p role="status">{note}</p>}
    {result && <section>
      <h2>{t.applied}</h2>
      <p>{t.from} {result.query.from} · {t.to} {result.query.to} · {t.who} {result.query.who || t.any} · {t.what} {result.query.action || t.any} · {t.node} {result.query.node ? nodeName(result.query.node) : t.anyNode} · {t.result} {t.results[result.query.result]}</p>
      {result.stale && <p role="status">{t.stale}</p>}
      <button data-admin-control="audit.export-results" type="button" onClick={exportResults}>{t.exportResults}</button>
    </section>}
    {lines && (lines.length ? <><p>{t.count(lines.length)}</p><table><thead><tr>
      {Object.values(t.columns).map(c => <th key={c}>{c}</th>)}</tr></thead><tbody>
      {lines.map((l, i) => <tr key={i}><td>{l.when}</td><td>{l.who}</td><td>{l.what}</td>
        <td>{nodeName(l.node)}</td><td>{l.result === "cancelled" ? t.cancelled : t.results[l.result]}</td><td>{t.via[l.via]}</td></tr>)}</tbody></table></> : <p data-admin-state="empty">{t.none}</p>)}
  </section>;
}
