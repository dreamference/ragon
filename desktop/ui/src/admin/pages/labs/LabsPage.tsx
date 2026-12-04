import { useEffect, useState } from "react";
import { labsEn as t, type LabsSource, type LabsSwitch } from "./labsSource";

/** The Labs section: each experimental switch with its state, what it does and how to go back. */
export function LabsPage({ source, initial }: { source: LabsSource; initial?: LabsSwitch[] }) {
  const [switches, setSwitches] = useState<LabsSwitch[] | undefined>(initial);
  const [note, setNote] = useState("");
  const reload = () => source.list().then(setSwitches, () => setNote(t.failed));
  useEffect(() => { if (!initial) void reload(); }, []);
  async function toggle(item: LabsSwitch, on: boolean) {
    try { await source.set(item.name, on); setNote(""); await reload(); } catch { setNote(t.failed); }
  }
  return <section className="admin-labs">
    <h2>{t.title}</h2>
    <p className="admin-help">{t.intro}</p>
    {switches?.length === 0 && <p>{t.none}</p>}
    {switches?.map(item => <div key={item.name} className="admin-field">
      <label><input type="checkbox" checked={item.on} onChange={event => void toggle(item, event.target.checked)} /> {item.name} · {item.on ? t.on : t.off}</label>
      <p className="admin-help"><strong>{t.effect}:</strong> {item.effect}</p>
      <p className="admin-help"><strong>{t.rollback}:</strong> {item.rollback}</p>
    </div>)}
    {note && <p role="status">{note}</p>}
  </section>;
}
