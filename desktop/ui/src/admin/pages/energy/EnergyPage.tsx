import { useState } from "react";
import type { AdminTransport } from "../../transport";
import { energyText as t } from "./text";
import { loadEnergy, periods, saveQuietHours, validQuietHours, type EnergyView, type Period } from "./energy";

const label: Record<Period, string> = { "24h": t.day, "7d": t.week, "30d": t.month };

export function EnergyTables({ view }: { view: EnergyView }) {
  if (!view.readings.length && !view.perDay.length) return <p>{t.none}</p>;
  return <div>
    <table><thead><tr><th>{t.time}</th><th>{t.watts}</th><th>{t.temperature}</th></tr></thead>
      <tbody>{view.readings.map(r => <tr key={r.at}><th scope="row">{r.at}</th><td>{r.watts}</td><td>{r.celsius}</td></tr>)}</tbody></table>
    <p>{t.estimate}</p>
    <table><thead><tr><th>{t.day_col}</th><th>{t.perDay}</th></tr></thead>
      <tbody>{view.perDay.map(r => <tr key={r.day}><th scope="row">{r.day}</th><td>{r.wh}</td></tr>)}</tbody></table>
  </div>;
}

export function EnergyPage({ transport, node }: { transport: AdminTransport; node: string }) {
  const [period, setPeriod] = useState<Period>("24h");
  const [view, setView] = useState<EnergyView | null>(null);
  const [error, setError] = useState("");
  const [from, setFrom] = useState("22:00");
  const [to, setTo] = useState("06:00");
  const [note, setNote] = useState("");
  const show = async () => {
    setError("");
    try { setView(await loadEnergy(transport, node, period)); } catch { setView(null); setError(t.failed); }
  };
  const save = async () => {
    setNote("");
    try { await saveQuietHours(transport, node, from, to); setNote(t.saved); } catch { setNote(t.saveFailed); }
  };
  return <section aria-label={t.title}><h2>{t.title}</h2>
    <label>{t.period} <select value={period} onChange={e => setPeriod(e.target.value as Period)}>
      {periods.map(p => <option key={p} value={p}>{label[p]}</option>)}</select></label>
    <button onClick={show}>{t.apply}</button>
    {error && <p role="alert">{error}</p>}
    {view && <EnergyTables view={view} />}
    <h3>{t.quietTitle}</h3><p>{t.quietNote}</p>
    <label>{t.quietFrom} <input value={from} onChange={e => setFrom(e.target.value)} /></label>
    <label>{t.quietTo} <input value={to} onChange={e => setTo(e.target.value)} /></label>
    <button disabled={!validQuietHours(from, to)} onClick={save}>{t.save}</button>
    {!validQuietHours(from, to) && <p role="alert">{t.badTime}</p>}
    {note && <p role="status">{note}</p>}</section>;
}
