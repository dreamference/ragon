import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { askAnchor } from "../../ask/anchors";
import { night as en } from "./english";
import { WINDOW, type NightApi, type NightStatus } from "./api";
import { NightController } from "./controller";

export interface NightHandlers {
  moveTask(index: number, by: -1 | 1): void;
  saveOrder(): void;
  setWindow(window: string): void;
  togglePause(): void;
  readReport(name: string): void;
  decide(id: string, decision: "taken" | "dropped"): void;
}

/** The hours form. Each reading of the schedule puts the node's hours in the field, unless other hours are typed there and not sent. */
function HoursForm({ status, setWindow }: { status: NightStatus; setWindow(window: string): void }) {
  const field = useRef<HTMLInputElement>(null);
  /** What the field holds when nobody has typed: the node's hours, or those just sent to it. */
  const untyped = useRef(status.window);
  useLayoutEffect(() => {
    const input = field.current!;
    if (input.value === untyped.current) input.value = status.window;
    untyped.current = status.window;
  }, [status]);
  return <form onSubmit={event => {
    event.preventDefault();
    const sent = String(new FormData(event.currentTarget).get("window") ?? "");
    if (WINDOW.test(sent)) untyped.current = sent;
    setWindow(sent);
  }}>
    <label>{en.window} <input ref={field} data-ask-part="night.enable" name="window" defaultValue={status.window} pattern={WINDOW.source} required /></label>
    <button {...askAnchor("night", "night.enable")} data-admin-control="night.hours" type="submit">{status.enabled ? en.setHours : en.enableHours}</button>
  </form>;
}

/** Draws the area from a status; no state of its own beyond the form fields. */
export function NightView({ status, order, node, message, unread, report, confirm, handlers, controls }: {
  status: NightStatus; order: string[]; node: string; message?: string; unread?: boolean; report?: string;
  confirm?: { id: string; decision: "taken" | "dropped" }; handlers: NightHandlers; controls?: { order: boolean; report: boolean; decide: boolean; hours: boolean; pause: boolean; resume: boolean };
}) {
  const queue = order.map(id => status.queue.find(task => task.id === id)).filter(task => task !== undefined);
  return <section aria-label={en.title} {...askAnchor("night", "night.status")}>
    {message && <p role="status">{message}</p>}
    {unread && message !== en.failed && <p role="status">{en.failed}</p>}
    <p>{status.enabled ? en.enabled : en.disabled}{status.pausedUntil && ` ${en.pausedUntil(status.pausedUntil)}`}</p>
    <h2>{en.queue}</h2>
    {queue.length === 0 ? <p>{en.queueEmpty}</p> : <ol>{queue.map((task, index) => <li key={task.id}>
      {task.text} ({task.status})
      {(!controls || controls.order) && <><button disabled={index === 0} onClick={() => handlers.moveTask(index, -1)}>{en.up}</button>
      <button disabled={index === queue.length - 1} onClick={() => handlers.moveTask(index, 1)}>{en.down}</button></>}
    </li>)}</ol>}
    {(!controls || controls.order) && <button disabled={queue.length === 0} onClick={handlers.saveOrder}>{en.save}</button>}
    <h2>{en.hours}</h2>
    {(!controls || controls.hours) ? <HoursForm status={status} setWindow={handlers.setWindow} /> : <p>{status.window}</p>}
    {(!controls || (status.pausedUntil ? controls.resume : controls.pause)) && <button {...(status.pausedUntil ? askAnchor("night", "night.resume") : askAnchor("night", "night.pause"))} data-admin-control="night.pause" onClick={handlers.togglePause}>{status.pausedUntil ? en.resume : en.pause}</button>}
    <h2>{en.reports}</h2>
    {status.reports.length === 0 ? <p>{en.reportsEmpty}</p> : <ul>{status.reports.map(name => <li key={name}>
      {name} {(!controls || controls.report) && <button onClick={() => handlers.readReport(name)}>{en.open}</button>}</li>)}</ul>}
    {report !== undefined && <pre>{report}</pre>}
    <h2>{en.results}</h2>
    {status.finished.length === 0 ? <p>{en.resultsEmpty}</p> : <ul>{status.finished.map(task => <li key={task.id}>
      {task.text} ({task.status}){task.decision ? ` · ${en[task.decision]}` : (!controls || controls.decide) && <>
        <button onClick={() => handlers.decide(task.id, "taken")}>{en.take}</button>
        <button onClick={() => handlers.decide(task.id, "dropped")}>{en.drop}</button></>}
    </li>)}</ul>}
    {confirm && <p role="alertdialog">{confirm.decision === "taken" ? en.takeEffect(confirm.id, node) : en.dropEffect(confirm.id, node)}</p>}
  </section>;
}

/** The stateful page; its state is a `NightController` bound to the target node. */
export function NightPage({ api, node, nodeId, offers }: { api: NightApi; node: string; nodeId: string; offers?(id: string): boolean }) {
  const [controller] = useState(() => new NightController(api, nodeId));
  controller.target(nodeId, api);
  const state = useSyncExternalStore(controller.subscribe, controller.snapshot, controller.snapshot);
  useEffect(() => { void controller.load(); }, [controller, api, nodeId]);
  // Read again when the pause shown runs out. A browser ahead of the node's clock still reads the pause
  // then, and asks again a little later. A read that fails, is overtaken or is not answered leaves the pause shown: it is
  // asked again, after twice as long each time and at most a minute, for as long as the page is open.
  useEffect(() => {
    const end = Date.parse(state.status?.pausedUntil ?? "");
    if (Number.isNaN(end)) return;
    const left = end - Date.now(), shown = state.status;
    let open = true, again = 5_000, patience = 60_000, timer: ReturnType<typeof setTimeout>;
    const wait = (ms: number) => {
      timer = setTimeout(async () => {
        // A read that is not answered is given up on, and the next one is waited for twice as long, at most 4 minutes.
        await Promise.race([controller.reread(), new Promise<void>(resolve => {
          timer = setTimeout(() => { patience = Math.min(patience * 2, 240_000); resolve(); }, patience);
        })]);
        clearTimeout(timer);
        if (!open || controller.snapshot().status !== shown) return;
        wait(again);
        again = Math.min(again * 2, 60_000);
      }, ms);
    };
    wait(Math.min(left > 0 ? left + 500 : 5_000, 2_147_483_647));
    return () => {
      open = false;
      clearTimeout(timer);
    };
  }, [controller, state.status]);
  if (!state.status) return <p role="status">{state.message ?? (state.unread ? en.failed : en.loading)}</p>;
  const handlers: NightHandlers = {
    moveTask: (index, by) => controller.moveTask(index, by),
    saveOrder: () => void controller.saveOrder(),
    setWindow: window => void controller.setWindow(window),
    togglePause: () => void controller.togglePause(),
    readReport: name => void controller.readReport(name),
    decide: (id, decision) => void controller.decide(id, decision),
  };
  return <NightView {...{ node, handlers }} controls={offers && { order: !!api.reorder, report: !!api.report, decide: !!api.decide,
    hours: offers("night.enable"), pause: offers("night.pause"), resume: offers("night.resume") }} status={state.status} order={state.order} message={state.message} unread={state.unread}
    report={state.report} confirm={state.confirm} />;
}
