// The first-run setup wizard (owner answer 33, spec RQ-33.1, row A59). It runs on the primary and
// only through the transport's catalogue actions (ActionForm keeps each action's dialog, step-up
// and job); progress is kept per primary so the wizard resumes where it was left.
import { useState } from "react";
import { ActionForm } from "../../ActionForm";
import { areas, type Area } from "../../english";
import { primaryNow, type AdminTransport, type NodeInfo, type Session } from "../../transport";
import { firstRunText as t } from "./english";
import {
  accountStep, advance, continueMark, dismiss, finish, FIRST_RUN_STEPS, freshState, goBack, leftForLater, loadState, reopen,
  saveState, stepActions, type FirstRunState, type StepDef, type Store,
} from "./firstRun";

export function FirstRunWizard({ node, session, transport, store, openJob, openArea, close }: {
  node: NodeInfo; session: Session; transport: AdminTransport; store: Store | null;
  openJob(id: string): void; openArea(area: Area): void; close(): void;
}) {
  const [state, setState] = useState<FirstRunState>(() => loadState(store, transport.primary) ?? freshState());
  const [role, setRole] = useState<"primary" | "secondary">("primary");
  const update = (next: FirstRunState) => {
    saveState(store, transport.primary, next);
    setState(next);
    if (next.finished) close();
  };
  const step = FIRST_RUN_STEPS[state.step];
  const last = state.step === FIRST_RUN_STEPS.length - 1;
  const markOf = (def: StepDef) => state.marks[def.id] === "done" ? t.done : state.marks[def.id] === "skipped" ? t.skipped : t.open;
  return <section className="admin-first-run" aria-labelledby="first-run-title">
    <h1 id="first-run-title">{t.title}</h1>
    <p>{t.intro(node.name)}</p>
    <ol className="admin-first-run-steps" aria-label={t.summaryTitle}>
      {FIRST_RUN_STEPS.map((def, index) =>
        <li key={def.id} aria-current={index === state.step ? "step" : undefined}>
          {t.steps[def.id]}{def.optional ? ` (${t.optional})` : ""} · {markOf(def)}</li>)}
    </ol>
    <p role="status">{t.progress(state.step + 1, FIRST_RUN_STEPS.length)}</p>
    <h2>{t.steps[step.id]}{step.optional ? ` (${t.optional})` : ""}</h2>
    <p>{t.hints[step.id]}</p>
    <StepBody {...{ step, node, session, transport, openJob, role, setRole }}
      later={leftForLater(state)} openArea={area => { update(finish(state)); openArea(area); }} />
    <nav className="admin-first-run-nav" aria-label={t.title}>
      {state.step > 0 && <button type="button" data-admin-control="first-run.back"
        onClick={() => update(goBack(state))}>{t.back}</button>}
      {!last && <button type="button" data-admin-control="first-run.skip"
        onClick={() => update(advance(state, "skipped"))}>{t.skip}</button>}
      {last
        ? <button type="button" className="primary" data-admin-control="first-run.finish"
          onClick={() => update(finish(state))}>{t.finish}</button>
        : <button type="button" className="primary" data-admin-control="first-run.next"
          onClick={() => update(advance(state, continueMark(transport, node.id, step, session)))}>{t.next}</button>}
      {!last && <button type="button" data-admin-control="first-run.dismiss"
        onClick={() => update(dismiss(state))}>{t.skipSetup}</button>}
    </nav>
  </section>;
}

function StepBody({ step, node, session, transport, openJob, role, setRole, later, openArea }: {
  step: StepDef; node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void;
  role: "primary" | "secondary"; setRole(role: "primary" | "secondary"): void;
  later: StepDef[]; openArea(area: Area): void;
}) {
  const { actions, missing } = stepActions(transport, node.id, step);
  const forms = actions.map(action =>
    <ActionForm key={JSON.stringify([node.id, primaryNow(transport), action.id])} {...{ action, node, session, transport, openJob }} />);
  const unavailable = missing && <p>{t.missing} {t.doLater(areas[step.area])}</p>;
  if (step.id === "account") {
    const verdict = accountStep(session);
    if (verdict.kind === "refused") return <p role="alert">{t.accountRefused(node.name)}</p>;
    if (verdict.kind === "atNode") return <><p>{t.accountsOff(node.name)}</p><pre>{t.accountCommand}</pre></>;
    return <><p>{t.accountExists(verdict.user)}</p>{forms}</>;
  }
  if (step.id === "role") {
    return <>
      <fieldset>
        <legend>{t.steps.role}</legend>
        <label><input type="radio" name="first-run-role" data-admin-control="first-run.role.primary"
          checked={role === "primary"} onChange={() => setRole("primary")} />{t.primaryChoice}</label>
        <label><input type="radio" name="first-run-role" data-admin-control="first-run.role.secondary"
          checked={role === "secondary"} onChange={() => setRole("secondary")} />{t.secondaryChoice}</label>
      </fieldset>
      <p>{role === "primary" ? t.primaryNow(node.name) : t.secondaryHow}</p>
    </>;
  }
  if (step.id === "check") {
    return <>
      {forms}{unavailable}
      <h3>{t.laterTitle}</h3>
      {later.length === 0 ? <p>{t.allDone}</p> : <ul>{later.map(def =>
        <li key={def.id}>{t.steps[def.id]}{" "}
          <button type="button" data-admin-control={`first-run.open.${def.area}`}
            onClick={() => openArea(def.area)}>{t.openArea(areas[def.area])}</button></li>)}</ul>}
    </>;
  }
  return <>{forms}{unavailable}{!missing && <p>{t.doLater(areas[step.area])}</p>}</>;
}

/** The Dashboard's offer: Start opens the wizard; Not now stops the offer (Settings still has the wizard). */
export function FirstRunOffer({ node, store, primary, start, later }: {
  node: NodeInfo; store: Store | null; primary: string; start(): void; later(): void;
}) {
  return <section className="admin-first-run-offer" aria-label={t.title}>
    <p>{t.offer(node.name)} {t.intro(node.name)}</p>
    <button type="button" className="primary" data-admin-control="first-run.start" onClick={start}>{t.start}</button>
    <button type="button" data-admin-control="first-run.later"
      onClick={() => { saveState(store, primary, dismiss(loadState(store, primary) ?? freshState())); later(); }}>{t.later}</button>
  </section>;
}

/** The Settings entry that brings the wizard back at the first step not done. */
export function FirstRunReopen({ store, primary, open }: { store: Store | null; primary: string; open(): void }) {
  return <button type="button" data-admin-control="first-run.reopen"
    onClick={() => { saveState(store, primary, reopen(loadState(store, primary))); open(); }}>{t.reopen}</button>;
}
