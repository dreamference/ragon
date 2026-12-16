import { useEffect, useRef, useState } from "react";
import { askAnchor } from "../../ask/anchors";
import { labsEn as t, type LabsSource, type LabsSwitch } from "./labsSource";

/** The Labs section: each experimental switch with its state, what it does and how to go back. */
export function LabsPage({ source, initial }: { source: LabsSource; initial?: LabsSwitch[] }) {
  const [switches, setSwitches] = useState<LabsSwitch[] | undefined>(initial);
  const [note, setNote] = useState("");
  const [pending, setPending] = useState(false);
  const scope = useRef<AbortController>(null);
  useEffect(() => {
    const controller = new AbortController();
    scope.current = controller;
    setSwitches(initial);
    setNote("");
    setPending(false);
    if (!initial) {
      void source.list().then(items => {
        if (!controller.signal.aborted) setSwitches(items);
      }, () => {
        if (!controller.signal.aborted) setNote(t.listFailed);
      });
    }
    return () => controller.abort();
  }, [source, initial]);

  async function toggle(item: LabsSwitch, on: boolean) {
    const signal = scope.current?.signal;
    if (!signal || signal.aborted || pending) return;
    setPending(true);
    setNote("");
    try {
      const summary = await source.set(item.name, on);
      if (signal.aborted) return;
      setSwitches(items => items?.map(entry => entry.name === item.name ? { ...entry, on } : entry));
      setNote(summary);
    } catch {
      if (!signal.aborted) setNote(t.failed);
    } finally {
      if (!signal.aborted) setPending(false);
    }
  }
  return <section {...askAnchor("labs", "labs.set")} className="admin-labs">
    <h2>{t.title}</h2>
    <p className="admin-help">{t.intro}</p>
    {switches?.length === 0 && <p>{t.none}</p>}
    {switches?.map(item => <div key={item.name} className="admin-field">
      <label><input className="switch" data-ask-part="labs.set" type="checkbox" checked={item.on} disabled={pending} onChange={event => void toggle(item, event.target.checked)} /> {item.name} · {item.on ? t.on : t.off}</label>
      <p className="admin-help"><strong>{t.effect}:</strong> {item.effect}</p>
      <p className="admin-help"><strong>{t.rollback}:</strong> {item.rollback}</p>
    </div>)}
    {note && <p role="status">{note}</p>}
  </section>;
}
