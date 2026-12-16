import { useCallback, useEffect, useRef, useState } from "react";
import { CheckStatus, useCheck } from "../../CheckStatus";
import { askAnchor } from "../../ask/anchors";
import { labsEn as t, type LabsSource, type LabsSwitch } from "./labsSource";

/** The Labs section: each experimental switch with its state, what it does and how to go back. */
export function LabsPage({ source, initial }: { source: LabsSource; initial?: LabsSwitch[] }) {
  const { check, run } = useCheck<LabsSwitch[]>(initial ? "idle" : "pending");
  const [changes, setChanges] = useState<Record<string, boolean>>({});
  const switches = check.value ?? initial;
  const refresh = useCallback(() => run(() => source.list()), [run, source]);
  const [note, setNote] = useState("");
  const [pending, setPending] = useState(false);
  const scope = useRef<AbortController>(null);
  useEffect(() => {
    const controller = new AbortController();
    scope.current = controller;
    setChanges({});
    setNote("");
    setPending(false);
    if (!initial) void refresh();
    return () => controller.abort();
  }, [refresh, initial]);

  async function toggle(item: LabsSwitch, on: boolean) {
    const signal = scope.current?.signal;
    if (!signal || signal.aborted || pending) return;
    setPending(true);
    setNote("");
    try {
      const summary = await source.set(item.name, on);
      if (signal.aborted) return;
      if (initial) setChanges(current => ({ ...current, [item.name]: on }));
      setNote(summary);
      if (!initial) await refresh();
    } catch {
      if (!signal.aborted) setNote(t.failed);
    } finally {
      if (!signal.aborted) setPending(false);
    }
  }
  return <section {...askAnchor("labs", "labs.set")} className="admin-labs">
    <h2>{t.title}</h2>
    <p className="admin-help">{t.intro}</p>
    <CheckStatus id="labs" check={check} retry={refresh} failure={t.listFailed} stale />
    {switches?.length === 0 && <p data-admin-state="empty">{t.none}</p>}
    {switches?.map(item => <div key={item.name} className="admin-field">
      <label><input className="switch" data-ask-part="labs.set" type="checkbox" checked={changes[item.name] ?? item.on} disabled={pending || check.phase === "pending" || check.phase === "failed"} onChange={event => void toggle(item, event.target.checked)} /> {item.name} · {(changes[item.name] ?? item.on) ? t.on : t.off}</label>
      <p className="admin-help"><strong>{t.effect}:</strong> {item.effect}</p>
      <p className="admin-help"><strong>{t.rollback}:</strong> {item.rollback}</p>
    </div>)}
    {note && <p role="status">{note}</p>}
  </section>;
}
