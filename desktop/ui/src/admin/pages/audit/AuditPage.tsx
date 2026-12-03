import { useState } from "react";
import { auditText as t } from "./auditText";
import { auditController, type AuditLine, type AuditQuery, type AuditSource } from "./auditController";

/** `save` hands the file to the host (a download on the admin's machine); tests pass a recorder. */
export function AuditPage({ source, save, initial }: {
  source: AuditSource; save(name: string, text: string): void; initial?: Partial<AuditQuery> & { lines?: AuditLine[] };
}) {
  const [query, setQuery] = useState<AuditQuery>({ from: "", to: "", result: "any", ...initial });
  const [lines, setLines] = useState<AuditLine[] | undefined>(initial?.lines);
  const [note, setNote] = useState("");
  const set = (patch: Partial<AuditQuery>) => setQuery(previous => ({ ...previous, ...patch }));
  const nodeName = (id: string) => source.nodes.find(node => node.id === id)?.name ?? id;
  const run = auditController(source, save);
  async function search() { const r = await run.search(query); if (r.lines) setLines(r.lines); setNote(r.note); }
  async function exportPeriod() { setNote((await run.exportPeriod(query)).note); }
  return <section className="admin-audit">
    <h2>{t.title}</h2>
    <form onSubmit={event => { event.preventDefault(); void search(); }}>
      <label>{t.who}<input value={query.who ?? ""} autoComplete="off" onChange={e => set({ who: e.target.value || undefined })} /></label>
      <label>{t.what}<input value={query.action ?? ""} autoComplete="off" onChange={e => set({ action: e.target.value || undefined })} /></label>
      <label>{t.node}<select aria-label={t.node} value={query.node ?? ""} onChange={e => set({ node: e.target.value || undefined })}>
        <option value="">{t.anyNode}</option>{source.nodes.map(n => <option key={n.id} value={n.id}>{n.name}</option>)}</select></label>
      <label>{t.from}<input required value={query.from} onChange={e => set({ from: e.target.value })} /></label>
      <label>{t.to}<input required value={query.to} onChange={e => set({ to: e.target.value })} /></label>
      <label>{t.result}<select aria-label={t.result} value={query.result} onChange={e => set({ result: e.target.value as AuditQuery["result"] })}>
        {(Object.keys(t.results) as (keyof typeof t.results)[]).map(r => <option key={r} value={r}>{t.results[r]}</option>)}</select></label>
      <button>{t.search}</button>
      <button type="button" onClick={() => void exportPeriod()}>{t.exportPeriod}</button>
    </form>
    <p>{t.retention}</p>
    {note && <p role="status">{note}</p>}
    {lines && (lines.length ? <><p>{t.count(lines.length)}</p><table><thead><tr>
      {Object.values(t.columns).map(c => <th key={c}>{c}</th>)}</tr></thead><tbody>
      {lines.map((l, i) => <tr key={i}><td>{l.when}</td><td>{l.who}</td><td>{l.what}</td>
        <td>{nodeName(l.node)}</td><td>{t.results[l.result]}</td><td>{t.via[l.via]}</td></tr>)}</tbody></table></> : <p>{t.none}</p>)}
  </section>;
}
