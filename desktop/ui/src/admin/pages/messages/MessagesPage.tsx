import { useEffect, useState } from "react";
import { messagesText as t } from "./messagesText";
import { parseMessageLog, type MessageLog } from "./messagesSource";

/** The 30-day message log. Everything in it is a stranger's text: React escapes it, and it is shown as text only. */
export function MessagesPage({ load, initial }: { load(): Promise<unknown>; initial?: MessageLog }) {
  const [log, setLog] = useState<MessageLog | undefined>(initial);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (initial) return;
    let live = true;
    load().then(body => {
      const parsed = parseMessageLog(body);
      if (!live) return;
      if (parsed) setLog(parsed); else setFailed(true);
    }).catch(() => { if (live) setFailed(true); });
    return () => { live = false; };
  }, [load, initial]);
  return <section className="admin-messages">
    <h2>{t.title}</h2>
    <p>{t.note}</p>
    {failed && <p role="alert">{t.failed}</p>}
    {log && !log.enabled && <p>{t.off}</p>}
    {log?.enabled && (log.messages.length ? <>
      <p>{t.count(log.messages.length)}</p>
      {log.truncated && <p>{t.more}</p>}
      <table><thead><tr>{Object.values(t.columns).map(c => <th key={c}>{c}</th>)}</tr></thead><tbody>
        {log.messages.map((m, i) => <tr key={i}><td>{new Date(m.time * 1000).toISOString().replace("T", " ").slice(0, 16)} UTC</td>
          <td>{t.directions[m.direction]}</td><td>{m.chat}</td><td>{m.sender}</td><td>{m.text}</td></tr>)}
      </tbody></table></> : <p>{t.none}</p>)}
  </section>;
}
