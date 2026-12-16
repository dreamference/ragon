import { useCallback, useEffect, useRef, useState } from "react";
import { CheckStatus, useCheck } from "../../CheckStatus";
import { askAnchor } from "../../ask/anchors";
import { labsEn as t, type LabsSource, type LabsSwitch } from "./labsSource";

/** What one row shows while its change is sent and after it returns; rows without a change have no entry. */
export interface LabsRowState { phase: "saving" | "saved" | "failed"; on: boolean; message: string }
export type LabsRows = Record<string, LabsRowState>;

/** A switch flips at once and says "Saving…" on its own row; the other switches stay usable. */
export function labsSaving(rows: LabsRows, name: string, on: boolean): LabsRows {
  return { ...rows, [name]: { phase: "saving", on, message: t.saving } };
}

/** The answer lands on the changed row: saved keeps the new state, a failure puts the old one back and says so. */
export function labsSettled(switches: LabsSwitch[], rows: LabsRows, name: string, on: boolean,
  outcome: { summary: string } | { failed: true }): { switches: LabsSwitch[]; rows: LabsRows } {
  if ("failed" in outcome) {
    const before = switches.find(entry => entry.name === name)?.on ?? !on;
    return { switches, rows: { ...rows, [name]: { phase: "failed", on: before, message: t.rowFailed(before ? t.on : t.off) } } };
  }
  return {
    switches: switches.map(entry => entry.name === name ? { ...entry, on } : entry),
    rows: { ...rows, [name]: { phase: "saved", on, message: outcome.summary ? t.saved(outcome.summary) : t.saved(on ? t.on : t.off) } },
  };
}

/** Presentation only: the switches with each row's own pending, saved or failed line. */
export function LabsView({ switches, rows, toggle, locked = false }: {
  switches: LabsSwitch[]; rows: LabsRows; toggle(item: LabsSwitch, on: boolean): void; locked?: boolean;
}) {
  return <>{switches.map(item => {
    const row = rows[item.name];
    const on = row?.phase === "saving" ? row.on : item.on;
    return <div key={item.name} className="admin-field" data-labs-row={item.name} aria-busy={row?.phase === "saving" || undefined}>
      <label><input className="switch" data-ask-part="labs.set" type="checkbox" checked={on} disabled={locked || row?.phase === "saving"}
        data-admin-control={`labs-switch-${item.name}`}
        onChange={event => toggle(item, event.target.checked)} /> {item.name} · {on ? t.on : t.off}</label>
      <p role={row?.phase === "failed" ? "alert" : "status"} data-labs-phase={row?.phase}>{row?.message}</p>
      <p className="admin-help"><strong>{t.effect}:</strong> {item.effect}</p>
      <p className="admin-help"><strong>{t.rollback}:</strong> {item.rollback}</p>
    </div>;
  })}</>;
}

/** The Labs section: each experimental switch with its state, what it does and how to go back. */
export function LabsPage({ source, initial }: { source: LabsSource; initial?: LabsSwitch[] }) {
  const { check, run } = useCheck<LabsSwitch[]>(initial ? "idle" : "pending");
  // Confirmed changes on top of the last read, until the next read replaces them.
  const [changes, setChanges] = useState<Record<string, boolean>>({});
  const switches = (check.value ?? initial)?.map(entry => entry.name in changes ? { ...entry, on: changes[entry.name] } : entry);
  const refresh = useCallback(() => run(() => source.list()), [run, source]);
  const [rows, setRows] = useState<LabsRows>({});
  const [note, setNote] = useState("");
  const scope = useRef<AbortController>(null);
  // Switches with a change on the way, updated at once (not at the next render) so a second click cannot slip in.
  const inFlight = useRef(new Set<string>());
  useEffect(() => {
    const controller = new AbortController();
    scope.current = controller;
    setChanges({});
    setRows({});
    inFlight.current = new Set();
    setNote("");
    if (!initial) void refresh();
    return () => controller.abort();
  }, [refresh, initial]);

  async function toggle(item: LabsSwitch, on: boolean) {
    const signal = scope.current?.signal;
    if (!signal || signal.aborted || inFlight.current.has(item.name)) return;
    const pending = inFlight.current;
    pending.add(item.name);
    setRows(previous => labsSaving(previous, item.name, on));
    let outcome: { summary: string } | { failed: true };
    try { outcome = { summary: await source.set(item.name, on) }; }
    catch { outcome = { failed: true }; }
    pending.delete(item.name);
    if (signal.aborted) return;
    if (!("failed" in outcome)) setChanges(current => ({ ...current, [item.name]: on }));
    setRows(previous => labsSettled([{ ...item }], previous, item.name, on, outcome).rows);
    // Read again once no row is in flight, so the page shows what the node reports.
    if (!initial && pending.size === 0 && !("failed" in outcome)) {
      await refresh();
      if (!signal.aborted) setChanges({});
    }
  }
  return <section {...askAnchor("labs", "labs.set")} className="admin-labs">
    <h2>{t.title}</h2>
    <p className="admin-help">{t.intro}</p>
    <CheckStatus id="labs" check={check} retry={refresh} failure={t.listFailed} stale />
    {switches?.length === 0 && <p data-admin-state="empty">{t.none}</p>}
    {switches && <LabsView switches={switches} rows={rows} locked={check.phase === "pending" || check.phase === "failed"} toggle={(item, on) => void toggle(item, on)} />}
    {note && <p role="alert">{note}</p>}
  </section>;
}
