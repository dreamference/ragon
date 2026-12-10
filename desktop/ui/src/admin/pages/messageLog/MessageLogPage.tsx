import { useEffect, useRef, useState } from "react";
import { messageLogController, type MessageLogSource, type MessageLogView } from "./messageLog";
import { messageLogText as t } from "./messageLogText";

const when = (seconds: number) => new Date(seconds * 1000).toISOString().replace(".000Z", "Z");

/** A paginated view of the message log; `initial` lets a test render a page without a source call. */
export function MessageLogPage({ source, initial }: { source: MessageLogSource; initial?: MessageLogView }) {
  const [view, setView] = useState<MessageLogView | undefined>(initial);
  const controller = useRef(messageLogController(source));
  useEffect(() => { controller.current = messageLogController(source); if (!initial) void controller.current.first().then(setView); }, [source, initial]);
  return <section className="admin-message-log">
    <h2>{t.title}</h2>
    {view?.failed && <p role="alert">{t.failed}</p>}
    {view && !view.failed && <p>{t.keep(view.keepDays)}</p>}
    {view && !view.failed && (view.records.length ? <table><thead><tr>{Object.values(t.columns).map(c => <th key={c}>{c}</th>)}</tr></thead>
      <tbody>{view.records.map((r, i) => <tr key={i}><td>{when(r.time)}</td><td>{t.directions[r.direction]}</td>
        <td>{r.chat}</td><td>{r.sender}</td><td>{r.text}</td></tr>)}</tbody></table> : <p>{t.none}</p>)}
    <button disabled={!view?.hasPrevious} onClick={() => void controller.current.back().then(setView)}>{t.previous}</button>
    <button disabled={!view?.hasNext} onClick={() => void controller.current.forward().then(setView)}>{t.next}</button>
  </section>;
}
