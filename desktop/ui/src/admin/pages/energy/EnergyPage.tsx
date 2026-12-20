import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { askAnchor } from "../../ask/anchors";
import { CheckStatus, useCheck } from "../../CheckStatus";
import {
  compareNullableNumber,
  compareText,
  nextSort,
  paginateRows,
  SortHeader,
  sortRows,
  TableToolbar,
  type SortDirection,
  type SortState,
} from "../../TableToolbar";
import { adminLocale, formatAdminNumber, formatDateTime } from "../../../i18n";
import type { AdminTransport } from "../../transport";
import { energyText as t } from "./text";
import { loadEnergy, periods, saveQuietHours, validQuietHours, type EnergyReadings, type EnergyView, type Period, type QuietHours } from "./energy";

const label = (period: Period): string => ({ "24h": t.day, "7d": t.week, "30d": t.month })[period];
// English keeps the ISO form it always showed (as Accounts does); another Admin language reads its own
// date form, still in UTC (the long time style names the zone). The CSV/export formats are elsewhere.
const utc = (seconds: number) => adminLocale() === "en"
  ? new Date(seconds * 1000).toISOString() : formatDateTime(seconds * 1000, { timeStyle: "long" });
const utcDay = (seconds: number) => adminLocale() === "en"
  ? new Date(seconds * 1000).toISOString().slice(0, 10) : formatDateTime(seconds * 1000, { timeStyle: undefined });
const sensor = (value: number | null) => value === null ? t.unavailable : formatAdminNumber(value, { maximumFractionDigits: 2 });
const empty = { from: "", to: "" };

export type EnergyReadingSortColumn = "time" | "watts" | "temperature";
export type EnergyDailySortColumn = "day" | "wh";
export const ENERGY_PAGE_SIZE = 25;

function EnergyReadingsSection({
  readings,
  pageSize = ENERGY_PAGE_SIZE,
}: {
  readings: EnergyReadings["readings"];
  pageSize?: number;
}) {
  const [filter, setFilter] = useState("");
  const [sort, setSort] = useState<SortState<EnergyReadingSortColumn>>();
  const [page, setPage] = useState(1);

  const needle = filter.trim().toLowerCase();
  const filtered = needle === ""
    ? readings
    : readings.filter(reading =>
      utc(reading.at).toLowerCase().includes(needle)
      || sensor(reading.watts).toLowerCase().includes(needle)
      || sensor(reading.celsius).toLowerCase().includes(needle),
    );

  const comparators: Record<
    EnergyReadingSortColumn,
    (a: EnergyReadings["readings"][number], b: EnergyReadings["readings"][number], dir: SortDirection) => number
  > = {
    time: (a, b, dir) => compareNullableNumber(a.at, b.at, dir),
    watts: (a, b, dir) => compareNullableNumber(a.watts, b.watts, dir),
    temperature: (a, b, dir) => compareNullableNumber(a.celsius, b.celsius, dir),
  };

  const sorted = sortRows(filtered, sort, comparators);
  const { pageRows, currentPage, totalPages, startIndex, endIndex } = paginateRows(sorted, page, pageSize);
  const isFiltered = needle !== "";

  return <>
    <TableToolbar
      controlPrefix="energy-readings"
      ariaLabel={t.readingsToolbar}
      filterLabel={t.filterReadings}
      filterPlaceholder={t.filterPlaceholder}
      search={filter}
      onSearch={value => { setFilter(value); setPage(1); }}
      isFiltered={isFiltered}
      onClearFilters={() => { setFilter(""); setPage(1); }}
      clearFiltersLabel={t.clearFilters}
      countText={t.showingReadings(startIndex, endIndex, filtered.length, readings.length)}
      currentPage={currentPage}
      totalPages={totalPages}
      onPage={setPage}
    />
    {filtered.length === 0 ? <div role="status">
      <p>{t.noMatchingReadings}</p>
      <button type="button" data-admin-control="energy-readings.empty-clear-filters"
        onClick={() => { setFilter(""); setPage(1); }}>{t.clearFilters}</button>
    </div> : <table className="admin-energy-readings-table">
      <thead><tr>
        <SortHeader column="time" label={t.time} sort={sort}
          onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }}
          controlPrefix="energy-readings" />
        <SortHeader column="watts" label={t.watts} sort={sort}
          onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }}
          controlPrefix="energy-readings" />
        <SortHeader column="temperature" label={t.temperature} sort={sort}
          onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }}
          controlPrefix="energy-readings" />
      </tr></thead>
      <tbody>{pageRows.map(r => <tr key={r.at}>
        <th scope="row">{utc(r.at)}</th><td>{sensor(r.watts)}</td><td>{sensor(r.celsius)}</td>
      </tr>)}</tbody>
    </table>}
  </>;
}

function EnergyDailySection({
  perDay,
  pageSize = ENERGY_PAGE_SIZE,
}: {
  perDay: EnergyReadings["perDay"];
  pageSize?: number;
}) {
  const [filter, setFilter] = useState("");
  const [sort, setSort] = useState<SortState<EnergyDailySortColumn>>();
  const [page, setPage] = useState(1);

  const needle = filter.trim().toLowerCase();
  const filtered = needle === ""
    ? perDay
    : perDay.filter(entry =>
      utcDay(entry.day).toLowerCase().includes(needle)
      || sensor(entry.wh).toLowerCase().includes(needle),
    );

  const comparators: Record<
    EnergyDailySortColumn,
    (a: EnergyReadings["perDay"][number], b: EnergyReadings["perDay"][number], dir: SortDirection) => number
  > = {
    day: (a, b, dir) => compareText(utcDay(a.day), utcDay(b.day), dir),
    wh: (a, b, dir) => compareNullableNumber(a.wh, b.wh, dir),
  };

  const sorted = sortRows(filtered, sort, comparators);
  const { pageRows, currentPage, totalPages, startIndex, endIndex } = paginateRows(sorted, page, pageSize);
  const isFiltered = needle !== "";

  return <>
    <p>{t.estimate}</p>
    <TableToolbar
      controlPrefix="energy-daily"
      ariaLabel={t.dailyToolbar}
      filterLabel={t.filterDaily}
      filterPlaceholder={t.filterDailyPlaceholder}
      search={filter}
      onSearch={value => { setFilter(value); setPage(1); }}
      isFiltered={isFiltered}
      onClearFilters={() => { setFilter(""); setPage(1); }}
      clearFiltersLabel={t.clearFilters}
      countText={t.showingDays(startIndex, endIndex, filtered.length, perDay.length)}
      currentPage={currentPage}
      totalPages={totalPages}
      onPage={setPage}
    />
    {filtered.length === 0 ? <div role="status">
      <p>{t.noMatchingDays}</p>
      <button type="button" data-admin-control="energy-daily.empty-clear-filters"
        onClick={() => { setFilter(""); setPage(1); }}>{t.clearFilters}</button>
    </div> : <table className="admin-energy-daily-table">
      <thead><tr>
        <SortHeader column="day" label={t.day_col} sort={sort}
          onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }}
          controlPrefix="energy-daily" />
        <SortHeader column="wh" label={t.perDay} sort={sort}
          onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }}
          controlPrefix="energy-daily" />
      </tr></thead>
      <tbody>{pageRows.map(r => <tr key={r.day}>
        <th scope="row">{utcDay(r.day)}</th><td>{sensor(r.wh)}</td>
      </tr>)}</tbody>
    </table>}
  </>;
}

/** The current readings: the summary the page opens with. */
export function EnergySummary({ view }: { view: EnergyReadings }) {
  return <dl>
    <dt>{t.nowWatts}</dt><dd>{sensor(view.current?.watts ?? null)}</dd>
    <dt>{t.nowTemperature}</dt><dd>{sensor(view.current?.celsius ?? null)}</dd>
    {view.current && <><dt>{t.sampledAt}</dt><dd>{utc(view.current.at)}</dd></>}
  </dl>;
}

export function EnergyTables({ view, pageSize = ENERGY_PAGE_SIZE }: { view: EnergyReadings; pageSize?: number }) {
  return <div><EnergySummary view={view} /><EnergyHistory view={view} pageSize={pageSize} /></div>;
}

/** The long part: readings of the period and the daily estimates. */
export function EnergyHistory({ view, pageSize = ENERGY_PAGE_SIZE }: { view: EnergyReadings; pageSize?: number }) {
  return <div>
    {!view.readings.length && !view.perDay.length && <p data-admin-state="empty">{t.none}</p>}
    {!!view.readings.length && <EnergyReadingsSection readings={view.readings} pageSize={pageSize} />}
    {!!view.perDay.length && <EnergyDailySection perDay={view.perDay} pageSize={pageSize} />}
  </div>;
}

export function EnergyStatusNotice({ unavailableReason, error }: { unavailableReason: string; error: string }) {
  if (error) return <p role="alert">{error}</p>;
  if (unavailableReason) return <p role="status" data-admin-control="energy-unavailable" data-admin-state="unavailable">{unavailableReason}</p>;
  return null;
}

/** Background quiet hours as a labelled settings section: the current interval in UTC, then the editor. */
export function QuietHoursSection({ saved, unavailable = false, children }: { saved: QuietHours | null | undefined; unavailable?: boolean; children: ReactNode }) {
  return <section className="admin-quiet-hours" aria-label={t.quietTitle}>
    <h3 aria-level={2}>{t.quietTitle}</h3>
    <p role="status">{saved ? t.quietNow(saved.from, saved.to) : saved === null && !unavailable ? t.off : ""}</p>
    <p className="admin-help">{t.quietNote}</p>
    {children}
  </section>;
}

/** Page order: summary, the quiet-hours settings near it, then the period controls and the long readings. */
export function EnergyLayout({ view, error, unavailableReason = "", quiet, controls }: { view: EnergyReadings | null; error: string; unavailableReason?: string; quiet: ReactNode; controls: ReactNode }) {
  return <>
    <EnergyStatusNotice unavailableReason={unavailableReason} error={error} />
    {view && <EnergySummary view={view} />}
    {quiet}
    <section className="admin-energy-history" aria-label={t.history}>
      <h3 aria-level={2}>{t.history}</h3>
      {controls}
      {view && <EnergyHistory view={view} />}
    </section>
  </>;
}

interface Props { transport: AdminTransport; node: string }

export function EnergyPage(props: Props) {
  return <NodeEnergy key={props.node} {...props} />;
}

function NodeEnergy({ transport, node }: Props) {
  const [period, setPeriod] = useState<Period>("24h");
  const { check, run } = useCheck<EnergyView & { period: Period }>("pending");
  const report = check.value?.period === period ? check.value : undefined;
  const view = report?.telemetry ?? null;
  const unavailableReason = report?.unavailableReason ?? "";
  const quietUnavailable = report?.quietHoursUnavailable === true;
  const [savedSpan, setSavedSpan] = useState<QuietHours | null>();
  const [draft, setDraft] = useState<QuietHours | null>(null);
  const [note, setNote] = useState("");
  const [saving, setSaving] = useState(false);
  const savingRequest = useRef<AbortController | null>(null);
  const revision = useRef(0);
  const readRevision = useRef(0);

  useEffect(() => {
    setSaving(false);
    return () => savingRequest.current?.abort();
  }, [transport]);

  const refresh = useCallback(() => run(async () => {
    const requestedRead = ++readRevision.current;
    const requestedRevision = revision.current;
    const report = await loadEnergy(transport, node, period);
    if (readRevision.current === requestedRead && revision.current === requestedRevision) setSavedSpan(report.quietHours);
    if (!report.telemetry && !report.telemetryUnavailable && !report.unavailableReason) throw new Error(t.failed);
    return { ...report, period };
  }), [run, node, period, transport]);
  useEffect(() => { void refresh(); return () => { readRevision.current++; }; }, [refresh]);

  const save = async (span: QuietHours | null) => {
    const request = new AbortController();
    savingRequest.current = request;
    setSaving(true);
    setNote("");
    try {
      const summary = await saveQuietHours(transport, node, span);
      if (request.signal.aborted) return;
      revision.current += 1;
      setSavedSpan(span);
      setDraft(null);
      setNote(summary);
    } catch {
      if (!request.signal.aborted) setNote(t.saveFailed);
    } finally {
      if (!request.signal.aborted) setSaving(false);
    }
  };

  const span = draft ?? savedSpan ?? empty;
  const valid = validQuietHours(span.from, span.to);
  return <section aria-label={t.title}>
    <EnergyLayout view={view} error="" unavailableReason={unavailableReason} controls={<>
      <label>{t.period} <select {...askAnchor("energy", "energy.show.period")} value={period} onChange={e => setPeriod(e.target.value as Period)}>
        {periods.map(p => <option key={p} value={p}>{label(p)}</option>)}</select></label>
      {check.phase !== "failed" && <button type="button" data-admin-control="refresh-energy" disabled={check.phase === "pending"}
        onClick={() => void refresh()}>{t.refresh}</button>}
      <CheckStatus id="energy" check={check} retry={() => void refresh()} failure={t.failed} stale={Boolean(report)} />
    </>} quiet={<QuietHoursSection saved={savedSpan} unavailable={quietUnavailable}>
    <fieldset disabled={savedSpan === undefined || saving || quietUnavailable}>
      <legend>{t.quietUtc}</legend>
      <label>{t.quietFrom} <input {...askAnchor("energy", "quiet-hours.set.from")} type="time" value={span.from} onChange={e => setDraft({ ...span, from: e.target.value })} /></label>
      <label>{t.quietTo} <input {...askAnchor("energy", "quiet-hours.set.to")} type="time" value={span.to} onChange={e => setDraft({ ...span, to: e.target.value })} /></label>
      <button {...askAnchor("energy", "quiet-hours.set")} disabled={!valid} onClick={() => void save(span)}>{t.save}</button>
      <button data-ask-part="quiet-hours.set" disabled={!savedSpan} onClick={() => void save(null)}>{t.clear}</button>
      {draft && !valid && <p role="alert">{t.badTime}</p>}
    </fieldset>
    {note && <p role="status">{note}</p>}
    </QuietHoursSection>} /></section>;
}
