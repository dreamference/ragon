import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { formatDateTime } from "../../../i18n";
import { displayText, messageLogController, type MessageLogSource, type MessageLogView } from "./messageLog";
import { messageLogText as t } from "./messageLogText";

const when = (seconds: number) => formatDateTime(seconds * 1000, { dateStyle: "medium", timeStyle: "medium" });

/** The primary's 30-day message log, a page at a time from the oldest; `initial` lets a test render a page. */
export function MessageLogPage({ source, initial }: { source: MessageLogSource; initial?: MessageLogView }) {
  const [view, setView] = useState<MessageLogView | undefined>(initial);
  const [busy, setBusy] = useState(false);
  const controller = useMemo(() => messageLogController(source), [source]);
  const asked = useRef(0);
  const show = useCallback(async (read: () => Promise<MessageLogView>) => {
    const mine = ++asked.current;
    setBusy(true);
    const next = await read();
    if (mine !== asked.current) return;
    setView(next);
    setBusy(false);
  }, []);
  useEffect(() => {
    if (!initial) void show(controller.first);
    return () => { asked.current += 1; };
  }, [controller, initial, show]);
  return <section aria-label={t.title} data-admin-section="message-log"><h2>{t.title}</h2><p>{t.scope}</p>
    {busy && <p role="status">{t.loading}</p>}
    {view?.failed && <><p role="alert">{t.failed}</p>
      <button type="button" data-admin-control="message-log.retry" disabled={busy} onClick={() => void show(controller.first)}>{t.retry}</button></>}
    {view && !view.failed && (view.records.length === 0 ? <p>{t.none}</p>
      : <table><thead><tr>{Object.values(t.columns).map(column => <th key={column}>{column}</th>)}</tr></thead>
        <tbody>{view.records.map((record, index) => <tr key={index}>
          <td><time dateTime={new Date(record.time * 1000).toISOString()}>{when(record.time)}</time></td>
          <td>{t.directions[record.direction]}</td><td><bdi>{displayText(record.chat)}</bdi></td><td><bdi>{displayText(record.sender)}</bdi></td>
          <td><bdi>{displayText(record.text, true)}</bdi></td></tr>)}</tbody></table>)}
    <button type="button" data-admin-control="message-log.older" disabled={busy || !view?.hasPrevious} onClick={() => void show(controller.back)}>{t.older}</button>
    <button type="button" data-admin-control="message-log.newer" disabled={busy || !view?.hasNext} onClick={() => void show(controller.forward)}>{t.newer}</button>
  </section>;
}
