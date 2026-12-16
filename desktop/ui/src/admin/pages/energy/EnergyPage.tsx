import { useEffect, useRef, useState, type ReactNode } from "react";
import { askAnchor } from "../../ask/anchors";
import type { AdminTransport } from "../../transport";
import { energyText as t } from "./text";
import { loadEnergy, periods, saveQuietHours, validQuietHours, type EnergyReadings, type Period, type QuietHours } from "./energy";

const label: Record<Period, string> = { "24h": t.day, "7d": t.week, "30d": t.month };
const utc = (seconds: number) => new Date(seconds * 1000).toISOString();
const sensor = (value: number | null) => value === null ? t.unavailable : value.toLocaleString(undefined, { maximumFractionDigits: 2 });
const empty = { from: "", to: "" };

/** The current readings: the summary the page opens with. */
export function EnergySummary({ view }: { view: EnergyReadings }) {
  return <dl>
    <dt>{t.nowWatts}</dt><dd>{sensor(view.current?.watts ?? null)}</dd>
    <dt>{t.nowTemperature}</dt><dd>{sensor(view.current?.celsius ?? null)}</dd>
    {view.current && <><dt>{t.sampledAt}</dt><dd>{utc(view.current.at)}</dd></>}
  </dl>;
}

export function EnergyTables({ view }: { view: EnergyReadings }) {
  return <div><EnergySummary view={view} /><EnergyHistory view={view} /></div>;
}

/** The long part: readings of the period and the daily estimates. */
export function EnergyHistory({ view }: { view: EnergyReadings }) {
  return <div>
    {!view.readings.length && !view.perDay.length && <p>{t.none}</p>}
    {!!view.readings.length && <table><thead><tr><th>{t.time}</th><th>{t.watts}</th><th>{t.temperature}</th></tr></thead>
      <tbody>{view.readings.map(r => <tr key={r.at}><th scope="row">{utc(r.at)}</th><td>{sensor(r.watts)}</td><td>{sensor(r.celsius)}</td></tr>)}</tbody></table>}
    {!!view.perDay.length && <><p>{t.estimate}</p>
      <table><thead><tr><th>{t.day_col}</th><th>{t.perDay}</th></tr></thead>
        <tbody>{view.perDay.map(r => <tr key={r.day}><th scope="row">{utc(r.day).slice(0, 10)}</th><td>{sensor(r.wh)}</td></tr>)}</tbody></table></>}
  </div>;
}

/** Background quiet hours as a labelled settings section: the current interval in UTC, then the editor. */
export function QuietHoursSection({ saved, children }: { saved: QuietHours | null | undefined; children: ReactNode }) {
  return <section className="admin-quiet-hours" aria-label={t.quietTitle}>
    <h3>{t.quietTitle}</h3>
    <p role="status">{saved ? t.quietNow(saved.from, saved.to) : saved === null ? t.off : ""}</p>
    <p className="admin-help">{t.quietNote}</p>
    {children}
  </section>;
}

/** Page order: summary, the quiet-hours settings near it, then the period controls and the long readings. */
export function EnergyLayout({ view, error, quiet, controls }: { view: EnergyReadings | null; error: string; quiet: ReactNode; controls: ReactNode }) {
  return <>
    {error && <p role="alert">{error}</p>}
    {view && <EnergySummary view={view} />}
    {quiet}
    <section className="admin-energy-history" aria-label={t.history}>
      <h3>{t.history}</h3>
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
  const [refresh, setRefresh] = useState(0);
  const [view, setView] = useState<EnergyReadings | null>(null);
  const [error, setError] = useState("");
  const [savedSpan, setSavedSpan] = useState<QuietHours | null>();
  const [draft, setDraft] = useState<QuietHours | null>(null);
  const [note, setNote] = useState("");
  const [saving, setSaving] = useState(false);
  const savingRequest = useRef<AbortController | null>(null);
  const revision = useRef(0);

  useEffect(() => {
    setSaving(false);
    return () => savingRequest.current?.abort();
  }, [transport]);

  useEffect(() => {
    let active = true;
    const requestedRevision = revision.current;
    setError("");
    setView(null);
    loadEnergy(transport, node, period).then(
      report => {
        if (!active) return;
        setView(report.telemetry);
        if (!report.telemetry) setError(t.failed);
        if (revision.current === requestedRevision) setSavedSpan(report.quietHours);
      },
      () => { if (active) setError(t.failed); },
    );
    return () => { active = false; };
  }, [transport, node, period, refresh]);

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
  return <section aria-label={t.title}><h2>{t.title}</h2>
    <EnergyLayout view={view} error={error} controls={<>
      <label>{t.period} <select {...askAnchor("energy", "energy.show.period")} value={period} onChange={e => setPeriod(e.target.value as Period)}>
        {periods.map(p => <option key={p} value={p}>{label[p]}</option>)}</select></label>
      <button onClick={() => setRefresh(count => count + 1)}>{t.refresh}</button>
    </>} quiet={<QuietHoursSection saved={savedSpan}>
    <fieldset disabled={savedSpan === undefined || saving}>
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
