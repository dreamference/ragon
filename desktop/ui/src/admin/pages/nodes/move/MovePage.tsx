import { useEffect, useRef, useState } from "react";
import { attemptNamedCopy, type CopyOutcome } from "../../../ActionForm";
import { askAnchor } from "../../../ask/anchors";
import { en } from "../../../english";
import type { NodeInfo } from "../../../transport";
import { choose, confirm, follow, followDelay, moveRequest, start, stepLines, type MoveState, type MoveTransport } from "./moveFlow";
import { moveText as t } from "./text";

/** One step to do by hand: its line and a Copy button that says whether the line was copied. */
function ManualStep({ line }: { line: string }) {
  const [outcome, setOutcome] = useState<CopyOutcome>();
  const code = useRef<HTMLElement>(null);
  return <li><code ref={code}>{line}</code>{" "}
    <button type="button" onClick={() => void attemptNamedCopy(line, undefined, code.current).then(setOutcome)}>{t.copy}</button>
    {outcome === "copied" && <>{" "}<span role="status">{en.copied}</span></>}
    {outcome === "failed" && <p role="alert">{t.copyFailed}</p>}
  </li>;
}

/** The view of one wizard page, with no hooks of its own: the page and the tests share it. */
export function MoveBody({ state, primary, accounts = true, busy = false, name = id => id, onPick, onStart, onBack, onProof }: {
  state: MoveState; primary: string; accounts?: boolean; busy?: boolean; name?(id: string): string; onPick(target: string): void; onStart(): void; onBack(): void; onProof(password: string): void;
}) {
  return <section className="admin-move">
    <h2>{t.title}</h2>
    {state.phase === "choose" && <>
      <p>{t.intro(primary)}</p>
      {state.blocked && <p role="alert">{state.blocked}</p>}
      <label>{t.choose}{" "}
        <select {...askAnchor("nodes", "node.primary")} data-admin-control="nodes.move-target" disabled={!!state.blocked} defaultValue="" onChange={e => onPick(e.target.value)}>
          <option value="" disabled />
          {state.candidates.map(id => <option key={id} value={id}>{name(id)}</option>)}
        </select></label>
    </>}
    {state.phase === "confirm" && <>
      {state.lines.map((line, i) => i === 0 ? <h3 key={i}>{line}</h3> : <p key={i}>{line}</p>)}
      <button type="button" data-admin-control="nodes.move-back" onClick={onBack}>{t.back}</button>
      <button type="button" data-admin-control="nodes.move-start" className="danger" onClick={onStart}>{t.start}</button>
    </>}
    {state.phase === "step-up" && <form onSubmit={e => { e.preventDefault();
      const proof = String(new FormData(e.currentTarget).get("password") ?? "");
      if (proof && (accounts || proof === primary)) onProof(proof); }}>
      <label>{accounts ? t.stepUp : t.localConfirm(primary)} <input name="password" required type={accounts ? "password" : "text"} autoComplete={accounts ? "current-password" : "off"} /></label>
      <button data-admin-control="nodes.move-confirm" type="submit" disabled={busy}>{t.start}</button>
    </form>}
    {state.phase === "running" && <p role="status">{t.running(name(state.target))}</p>}
    {state.phase === "moved" && <p role="status">{state.line}</p>}
    {(state.phase === "rolled-back" || state.phase === "manual") && <>
      <p role="alert">{state.line}</p>
      {state.phase === "manual" && <ul>{state.manual.map(line => <ManualStep key={line} line={line} />)}</ul>}
      <ul>{stepLines(state.steps).map((line, i) => <li key={i}>{line}</li>)}</ul>
    </>}
    {(state.phase === "failed" || state.phase === "lost") && <p role="alert">{state.line}</p>}
    {state.phase === "failed" && <button type="button" data-admin-control="nodes.move-back" onClick={onBack}>{t.back}</button>}
  </section>;
}

/** The move-primary wizard on the primary: choose, confirm (with the password), then follow the job to its end. */
export function MovePage({ nodes, primary: current, transport, accounts = true }: { nodes: NodeInfo[]; primary: string; accounts?: boolean; transport: MoveTransport }) {
  const [state, setState] = useState<MoveState>(() => choose(nodes, current));
  // The primary this move was chosen for. When it changes meanwhile, nothing goes to the new one: Back chooses again.
  const [primary, setPrimary] = useState(current);
  const [tick, setTick] = useState(0);
  // One move at a time: a second submit before the first is answered is no second request.
  const sending = useRef(false);
  const [busy, setBusy] = useState(false);
  const name = (id: string) => nodes.find(n => n.id === id)?.name ?? id;
  // While the job runs the job is read again every few seconds; while the primary is out of reach
  // (spec 4.6) the reads back off for five minutes, then the page shows the last known state.
  // An unchanged answer bumps the tick so the next read is scheduled.
  useEffect(() => {
    if (state.phase !== "running") return;
    const timer = setTimeout(() => {
      void follow(transport, primary, state, Date.now(), name).then(next => (next === state ? setTick(n => n + 1) : setState(next)));
    }, followDelay(state));
    return () => clearTimeout(timer);
  }, [state, tick, transport, primary]);
  const target = "target" in state ? state.target : "";
  return <MoveBody state={state} primary={name(primary)} name={name} accounts={accounts} busy={busy}
    onPick={id => setState(confirm(nodes, primary, id))}
    onBack={() => { setPrimary(current); setState(choose(nodes, current)); }}
    onStart={() => setState({ phase: "step-up", target })}
    onProof={password => {
      if (sending.current) return;
      sending.current = true;
      setBusy(true);
      void transport.stepUp(moveRequest(primary, target), password)
        .then(token => start(transport, primary, target, token), () => ({ phase: "failed", line: t.failed }) as MoveState)
        .then(setState)
        .finally(() => { sending.current = false; setBusy(false); });
    }} />;
}
