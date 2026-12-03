import { useEffect, useState } from "react";
import { night as en } from "./english";
import { move, WINDOW, type NightApi, type NightStatus } from "./api";

export interface NightHandlers {
  moveTask(index: number, by: -1 | 1): void;
  saveOrder(): void;
  setWindow(window: string): void;
  togglePause(): void;
  readReport(name: string): void;
  decide(id: string, decision: "taken" | "dropped"): void;
}

/** Draws the area from a status; no state of its own beyond the form fields. */
export function NightView({ status, order, node, message, report, confirm, handlers }: {
  status: NightStatus; order: string[]; node: string; message?: string; report?: string;
  confirm?: { id: string; decision: "taken" | "dropped" }; handlers: NightHandlers;
}) {
  const queue = order.map(id => status.queue.find(task => task.id === id)).filter(task => task !== undefined);
  return <section aria-label={en.title}>
    <h2>{en.title} · {node}</h2>
    {message && <p role="status">{message}</p>}
    <p>{status.enabled ? en.enabled : en.disabled}{status.pausedUntil && ` ${en.pausedUntil(status.pausedUntil)}`}</p>
    <h3>{en.queue}</h3>
    {queue.length === 0 ? <p>{en.queueEmpty}</p> : <ol>{queue.map((task, index) => <li key={task.id}>
      {task.text} ({task.status})
      <button disabled={index === 0} onClick={() => handlers.moveTask(index, -1)}>{en.up}</button>
      <button disabled={index === queue.length - 1} onClick={() => handlers.moveTask(index, 1)}>{en.down}</button>
    </li>)}</ol>}
    <button disabled={queue.length === 0} onClick={handlers.saveOrder}>{en.save}</button>
    <h3>{en.hours}</h3>
    <form onSubmit={event => {
      event.preventDefault();
      handlers.setWindow(String(new FormData(event.currentTarget).get("window") ?? ""));
    }}>
      <label>{en.window} <input name="window" defaultValue={status.window} pattern={WINDOW.source} required /></label>
      <button type="submit">{en.setHours}</button>
    </form>
    <button onClick={handlers.togglePause}>{status.pausedUntil ? en.resume : en.pause}</button>
    <h3>{en.reports}</h3>
    {status.reports.length === 0 ? <p>{en.reportsEmpty}</p> : <ul>{status.reports.map(name => <li key={name}>
      {name} <button onClick={() => handlers.readReport(name)}>{en.open}</button></li>)}</ul>}
    {report !== undefined && <pre>{report}</pre>}
    <h3>{en.results}</h3>
    {status.finished.length === 0 ? <p>{en.resultsEmpty}</p> : <ul>{status.finished.map(task => <li key={task.id}>
      {task.text} ({task.status}){task.decision ? ` · ${en[task.decision]}` : <>
        <button onClick={() => handlers.decide(task.id, "taken")}>{en.take}</button>
        <button onClick={() => handlers.decide(task.id, "dropped")}>{en.drop}</button></>}
    </li>)}</ul>}
    {confirm && <p role="alertdialog">{confirm.decision === "taken" ? en.takeEffect(confirm.id) : en.dropEffect(confirm.id)}</p>}
  </section>;
}

/** The stateful page: loads the status, keeps the draft order, asks before a drop. */
export function NightPage({ api, node }: { api: NightApi; node: string }) {
  const [status, setStatus] = useState<NightStatus>();
  const [order, setOrder] = useState<string[]>([]);
  const [message, setMessage] = useState<string>();
  const [report, setReport] = useState<string>();
  const [pending, setPending] = useState<{ id: string; decision: "taken" | "dropped" }>();
  const load = async () => {
    const next = await api.status();
    setStatus(next); setOrder(next.queue.map(task => task.id));
  };
  const run = async (work: () => Promise<void>, ok: string) => {
    try { await work(); setMessage(ok); await load(); } catch { setMessage(en.failed); }
  };
  useEffect(() => { void load().catch(() => setMessage(en.failed)); }, [api]);
  if (!status) return <p>{message ?? "…"}</p>;
  const handlers: NightHandlers = {
    moveTask: (index, by) => setOrder(move(order, index, by)),
    saveOrder: () => void run(() => api.reorder(order), en.saved),
    setWindow: window => WINDOW.test(window) ? void run(() => api.setWindow(window), en.saved) : setMessage(en.windowBad),
    togglePause: () => void run(() => status.pausedUntil ? api.resume() : api.pause("8h"), en.saved),
    readReport: name => void api.report(name).then(setReport, () => setMessage(en.failed)),
    // Dropping deletes a branch: the first press shows the effect, the second one confirms.
    decide: (id, decision) => {
      if (decision === "dropped" && !(pending?.id === id && pending.decision === decision)) { setPending({ id, decision }); return; }
      setPending(undefined);
      void run(() => api.decide(id, decision), en.decided(id, en[decision]));
    },
  };
  return <NightView {...{ status, order, node, message, report, handlers }} confirm={pending} />;
}
