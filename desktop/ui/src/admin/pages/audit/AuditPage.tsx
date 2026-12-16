import { askAnchor } from "../../ask/anchors";
import { useRef, useState } from "react";
import { askAnchor } from "../../ask/anchors";
import { CheckStatus, useCheck } from "../../CheckStatus";
import {
  compareText,
  nextSort,
  paginateRows,
  SortHeader,
  sortRows,
  TableToolbar,
  type SortDirection,
  type SortState,
} from "../../TableToolbar";
import { validRange } from "./auditSource";
import { auditText as t } from "./auditText";
import { auditController, type AuditLine, type AuditQuery, type AuditSource } from "./auditController";

export type AuditSortColumn = keyof typeof t.columns;
export const AUDIT_PAGE_SIZE = 25;

export function AuditResultsTable({
  lines,
  nodeName,
  initialFilter = "",
  initialSort,
  initialPage = 1,
  pageSize = AUDIT_PAGE_SIZE,
}: {
  lines: AuditLine[];
  nodeName(id: string): string;
  initialFilter?: string;
  initialSort?: SortState<AuditSortColumn>;
  initialPage?: number;
  pageSize?: number;
}) {
  const [filter, setFilter] = useState(initialFilter);
  const [sort, setSort] = useState<SortState<AuditSortColumn> | undefined>(initialSort);
  const [page, setPage] = useState(initialPage);

  if (lines.length === 0) return <p data-admin-state="empty">{t.none}</p>;

  const needle = filter.trim().toLowerCase();
  const filtered = needle === ""
    ? lines
    : lines.filter(line =>
      line.when.toLowerCase().includes(needle)
      || line.who.toLowerCase().includes(needle)
      || line.what.toLowerCase().includes(needle)
      || nodeName(line.node).toLowerCase().includes(needle)
      || t.results[line.result].toLowerCase().includes(needle)
      || t.via[line.via].toLowerCase().includes(needle),
    );

  const comparators: Record<AuditSortColumn, (a: AuditLine, b: AuditLine, dir: SortDirection) => number> = {
    when: (a, b, dir) => compareText(a.when, b.when, dir),
    who: (a, b, dir) => compareText(a.who, b.who, dir),
    what: (a, b, dir) => compareText(a.what, b.what, dir),
    node: (a, b, dir) => compareText(nodeName(a.node), nodeName(b.node), dir),
    result: (a, b, dir) => compareText(t.results[a.result], t.results[b.result], dir),
    via: (a, b, dir) => compareText(t.via[a.via], t.via[b.via], dir),
  };

  const sorted = sortRows(filtered, sort, comparators);
  const { pageRows, currentPage, totalPages, startIndex, endIndex } = paginateRows(sorted, page, pageSize);
  const isFiltered = needle !== "";

  return <>
    <TableToolbar
      controlPrefix="audit-results"
      ariaLabel={t.resultsToolbar}
      filterLabel={t.filterResults}
      filterPlaceholder={t.filterPlaceholder}
      search={filter}
      onSearch={value => { setFilter(value); setPage(1); }}
      isFiltered={isFiltered}
      onClearFilters={() => { setFilter(""); setPage(1); }}
      clearFiltersLabel={t.clearFilters}
      countText={t.showingCount(startIndex, endIndex, filtered.length, lines.length)}
      currentPage={currentPage}
      totalPages={totalPages}
      onPage={setPage}
    />
    {filtered.length === 0 ? <div role="status">
      <p>{t.noFilteredResults}</p>
      <button type="button" data-admin-control="audit-results.empty-clear-filters"
        onClick={() => { setFilter(""); setPage(1); }}>{t.clearFilters}</button>
    </div> : <table className="admin-audit-table">
      <thead><tr>
        {(Object.keys(t.columns) as AuditSortColumn[]).map(col =>
          <SortHeader key={col} column={col} label={t.columns[col]} sort={sort}
            onSort={column => { setSort(prev => nextSort(prev, column)); setPage(1); }}
            controlPrefix="audit-results" />)}
      </tr></thead>
      <tbody>
        {pageRows.map((l, i) => <tr key={`${l.when}:${l.who}:${l.what}:${startIndex + i}`}>
          <td>{l.when}</td><td>{l.who}</td><td>{l.what}</td>
          <td>{nodeName(l.node)}</td><td>{t.results[l.result]}</td><td>{t.via[l.via]}</td>
        </tr>)}
      </tbody>
    </table>}
  </>;
}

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
    {lines && <AuditResultsTable lines={lines} nodeName={nodeName} />}
  </section>;
}
