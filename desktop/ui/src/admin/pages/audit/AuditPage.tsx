import { askAnchor } from "../../ask/anchors";
import { useRef, useState } from "react";
import { CheckStatus, useCheck } from "../../CheckStatus";
import { validRange } from "./auditSource";
import { auditText as t } from "./auditText";
import { auditController, type AuditLine, type AuditQuery, type AuditSource } from "./auditController";

/** `save` hands the file to the host (a download on the admin's machine); tests pass a recorder. */
export function AuditPage({ source, save, initial }: {
  source: AuditSource; save(name: string, text: string): void; initial?: Partial<AuditQuery> & { lines?: AuditLine[] };
}) {
  const [query, setQuery] = useState<AuditQuery>({ from: "", to: "", result: "any", ...initial });
  const { check, run: runCheck } = useCheck<AuditLine[]>();
  const lines = check.value ?? initial?.lines;
  const attempted = useRef<AuditQuery>(query);
  const [note, setNote] = useState("");
  const set = (patch: Partial<AuditQuery>) => setQuery(previous => ({ ...previous, ...patch }));
  const nodeName = (id: string) => source.nodes.find(node => node.id === id)?.name ?? id;
  const run = auditController(source, save);
  function search(next: AuditQuery) {
    attempted.current = next;
    setNote("");
    return runCheck(async () => {
      const result = await run.search(next);
      if (!result.lines) throw new Error(result.note);
      return result.lines;
    });
  }
  async function exportPeriod() { setNote((await run.exportPeriod(query)).note); }
  return <section className="admin-audit">
    <h2>{t.title}</h2>
    <form onSubmit={event => { event.preventDefault(); if (validRange(query.from, query.to)) void search(query); else setNote(t.badRange); }}>
      <label>{t.who}<input {...askAnchor("audit", "audit.search.who")} value={query.who ?? ""} autoComplete="off" onChange={e => set({ who: e.target.value || undefined })} /></label>
      <label>{t.what}<input {...askAnchor("audit", "audit.search.action")} value={query.action ?? ""} autoComplete="off" onChange={e => set({ action: e.target.value || undefined })} /></label>
      <label>{t.node}<select {...askAnchor("audit", "audit.search.node")} aria-label={t.node} value={query.node ?? ""} onChange={e => set({ node: e.target.value || undefined })}>
        <option value="">{t.anyNode}</option>{source.nodes.map(n => <option key={n.id} value={n.id}>{n.name}</option>)}</select></label>
      <label>{t.from}<input {...askAnchor("audit", "audit.search.from")} required value={query.from} onChange={e => set({ from: e.target.value })} /></label>
      <label>{t.to}<input {...askAnchor("audit", "audit.search.to")} required value={query.to} onChange={e => set({ to: e.target.value })} /></label>
      <label>{t.result}<select {...askAnchor("audit", "audit.search.result")} aria-label={t.result} value={query.result} onChange={e => set({ result: e.target.value as AuditQuery["result"] })}>
        {(Object.keys(t.results) as (keyof typeof t.results)[]).map(r => <option key={r} value={r}>{t.results[r]}</option>)}</select></label>
      <button>{t.search}</button>
      <button type="button" onClick={() => void exportPeriod()}>{t.exportPeriod}</button>
    </form>
    <p {...askAnchor("audit", "fact.audit.retention")}>{t.retention}</p>
    <CheckStatus id="audit-search" check={check} failure={t.failed} retry={() => void search(attempted.current)} stale />
    {note && <p role="status">{note}</p>}
    {lines && (lines.length ? <><p>{t.count(lines.length)}</p><table><thead><tr>
      {Object.values(t.columns).map(c => <th key={c}>{c}</th>)}</tr></thead><tbody>
      {lines.map((l, i) => <tr key={i}><td>{l.when}</td><td>{l.who}</td><td>{l.what}</td>
        <td>{nodeName(l.node)}</td><td>{t.results[l.result]}</td><td>{t.via[l.via]}</td></tr>)}</tbody></table></> : <p data-admin-state="empty">{t.none}</p>)}
  </section>;
}
