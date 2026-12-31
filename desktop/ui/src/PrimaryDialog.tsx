// The one question about a primary (primary.ts): its name and fingerprint before the first use, that
// it takes the place of the sign-in at another cluster, or that its identity changed. The primary is
// asked who it is when the dialog opens, and what is sent afterwards names exactly the fingerprint
// drawn here, so the launcher acts for no other machine. A labelled modal dialog: "Not now" has the
// focus, so Enter alone accepts nothing; Escape puts it away; Tab stays inside.
import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";

import { say, type AccountState, type FormMode } from "./account";
import { AccountGate, wrapFocus, type GateStopTurn } from "./AccountGate";
import { RagonMark } from "./icons";
import { primaryStep, shortFingerprint, stateAt, type PrimaryAnswer, type PrimaryChoice, type PrimaryKind, type PrimaryLook } from "./primary";

export interface PrimaryCalls {
  look: (choice: string) => Promise<PrimaryLook>;
  use: (to: PrimaryChoice) => Promise<PrimaryAnswer>;
  signIn: (to: PrimaryChoice, mode: FormMode, username: string, password: string) => Promise<PrimaryAnswer>;
  /** Absent where a required password cannot be replaced (an editor). */
  replacePassword?: (to: PrimaryChoice, username: string, password: string, newPassword: string) => Promise<PrimaryAnswer>;
}

/** The new primary, and what stopped with the old sign-in. */
export interface PrimaryTaken {
  name: string;
  unlinked: string[];
}

const TITLES: Record<PrimaryKind, string> = { first: "FirstTrustTitle", there: "SignInTitle", changed: "IdentityChangedTitle" };
const reason = (error: unknown) => (error instanceof Error ? error.message : String(error));

export function PrimaryDialog(props: {
  /** The window's account, for its words in the user's language; null while it could not be read. */
  state: AccountState | null;
  choice: string;
  kind: PrimaryKind;
  calls: PrimaryCalls;
  onTaken: (taken: PrimaryTaken) => void;
  onDismiss: () => void;
  stopTurn?: GateStopTurn;
}) {
  const { choice, calls } = props;
  const text = props.state?.text ?? {};
  const [look, setLook] = useState<PrimaryLook | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [form, setForm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const taken = useRef<PrimaryTaken | null>(null);
  useEffect(() => {
    let live = true;
    setLook(null);
    setError(null);
    calls.look(choice).then((found) => {
      if (!live) return;
      setLook(found);
      setError(found.error === null ? null : found.error || say(text, "AccountsUnreachable"));
    }, (failed) => { if (live) setError(reason(failed) || say(text, "AccountsUnreachable")); });
    return () => { live = false; };
    // The calls are the window's own; only another primary or a retry asks again.
  }, [choice, attempt]); // eslint-disable-line react-hooks/exhaustive-deps

  const known = look && look.error === null ? look : null;
  // Whether a sign-in goes is what the primary's own answer says; the window may not have read its account yet.
  const kind: PrimaryKind = known && props.kind !== "changed" ? (known.current ? "there" : "first") : props.kind;
  // It has no account and it is this computer (chosen now, or set up anew under the same name): the first account is made here.
  const createHere = known?.setup === true && (known.local === true || (kind === "changed" && props.state?.local === true));
  const asked = known ? primaryStep(known, kind) : null;
  const step = asked === "setup" && createHere ? "signIn" : asked;
  const name = known?.name || choice;
  const print = shortFingerprint(known?.certificate);
  const to: PrimaryChoice | null = known?.certificate ? { choice, certificate: known.certificate, replace: known.current?.id ?? "no" } : null;

  if (form && known && to) {
    const answered = (answer: PrimaryAnswer) => {
      if (!answer.ok) return answer;
      taken.current = { name, unlinked: answer.unlinked };
      return { ok: true as const, username: answer.username ?? "", role: answer.role, mustChangePassword: false };
    };
    return (
      <AccountGate state={stateAt(props.state, known)} view={{ kind: createHere ? "createFirst" : "signIn" }}
        about={<PrimaryFacts text={text} print={print} current={known.current} />}
        submit={async (mode, username, password) => answered(await calls.signIn(to, mode, username, password))}
        replacePassword={calls.replacePassword ? async (username, password, next) => answered(await calls.replacePassword!(to, username, password, next)) : undefined}
        onSignedIn={() => props.onTaken(taken.current ?? { name, unlinked: [] })}
        onRetry={() => {}} onDismiss={props.onDismiss} onCancel={props.onDismiss} stopTurn={props.stopTurn} />
    );
  }

  const use = async () => {
    if (!to) return;
    setBusy(true);
    setError(null);
    let answer: PrimaryAnswer;
    try {
      answer = await calls.use(to);
    } catch (failed) {
      answer = { ok: false, code: null, message: reason(failed) };
    }
    setBusy(false);
    if (answer.ok) props.onTaken({ name, unlinked: answer.unlinked });
    else setError(answer.message || say(text, "AccountsUnreachable"));
  };
  const looking = !look && error === null;
  const body = looking ? say(text, "LookingAtPrimary", choice)
    : !known ? null
      : step === "noIdentity" ? say(text, "NoIdentity", name)
        : step === "setup" ? say(text, "FirstAccountElsewhere", name)
          : step === "terminal" ? say(text, "SignInInTerminal", name, `ragon login --primary ${choice} --device-auth`)
            : say(text, kind === "changed" ? "IdentityChangedAsk" : "FirstTrustAsk", name);
  const goes = step === "use" || step === "signIn";
  return (
    <NoteDialog stopTurn={props.stopTurn} title={say(text, TITLES[kind], name)} body={body} busy={busy || looking} error={error} onDismiss={() => { if (!busy) props.onDismiss(); }} dismissLabel={say(text, "NotNowAction")}
      action={goes ? { label: say(text, kind === "changed" ? "SignInAgainAction" : step === "signIn" || kind === "there" ? "SignInAction" : "ContinueAction"), run: () => { if (step === "use") void use(); else setForm(true); } }
        : !looking && !known ? { label: say(text, "RetryAction"), run: () => setAttempt(attempt + 1) } : null}>
      {goes || step === "terminal" || step === "setup" ? <PrimaryFacts text={text} print={print} current={step === "setup" ? null : known?.current ?? null} /> : null}
    </NoteDialog>
  );
}

/** What is confirmed: the fingerprint, and whose sign-in goes. */
function PrimaryFacts({ text, print, current }: { text: Record<string, string>; print: string | null; current: { name: string } | null }) {
  return (
    <div className="primary-facts">
      {print ? <p className="primary-print">{say(text, "PrimaryFingerprint", print)}</p> : null}
      {current ? <p className="primary-replaces">{say(text, "ReplacesSignIn", current.name)}</p> : null}
    </div>
  );
}

/** Said once after a sign-in was replaced: what no longer works, a line each. */
export function UnlinkedDialog({ text, taken, onDismiss }: { text: Record<string, string>; taken: PrimaryTaken; onDismiss: () => void }) {
  return (
    <NoteDialog title={say(text, "UnlinkedTitle", taken.name)} body={say(text, "UnlinkedNote")} busy={false} error={null} onDismiss={onDismiss} dismissLabel={say(text, "ContinueAction")} action={null}>
      <ul className="primary-unlinked">{taken.unlinked.map((line) => <li key={line}>{line}</li>)}</ul>
    </NoteDialog>
  );
}

/** A note over the window with at most one thing to do; "Not now" has the focus. */
export function NoteDialog(props: {
  title: string; body: string | null; busy: boolean; error: string | null; children?: ReactNode;
  action: { label: string; run: () => void } | null; dismissLabel: string; onDismiss: () => void;
  stopTurn?: GateStopTurn;
}) {
  const no = useRef<HTMLButtonElement>(null);
  const canFocus = !props.busy || Boolean(props.stopTurn);
  useEffect(() => { if (canFocus) no.current?.focus(); }, [canFocus]);
  const keys = (event: KeyboardEvent<HTMLDivElement>) => {
    props.stopTurn?.onKeyDown(event);
    if (event.defaultPrevented) return;
    if (event.key === "Tab") {
      const next = wrapFocus([...event.currentTarget.querySelectorAll<HTMLElement>("button:not([disabled])")], document.activeElement, event.shiftKey);
      if (!next) return;
      event.preventDefault();
      next.focus();
    } else if (event.key === "Escape") {
      event.preventDefault();
      props.onDismiss();
    }
  };
  return (
    <div className="dialog-backdrop" onKeyDown={keys}>
      <section className="dialog account-gate" role="alertdialog" aria-modal="true" aria-labelledby="account-title" aria-describedby="account-body" aria-busy={props.busy || undefined}>
        <header><RagonMark size={24} /><h2 id="account-title">{props.title}</h2></header>
        <div id="account-body">
          {props.body ? <p className="dialog-note" aria-live="polite">{props.body}</p> : null}
          {props.children}
        </div>
        {props.error ? <p id="account-error" className="account-error" role="alert">{props.error}</p> : null}
        <div className="buttons dialog-buttons">
          {props.action ? <button disabled={props.busy} onClick={props.action.run}>{props.action.label}</button> : null}
          {props.stopTurn ? <button type="button" onClick={props.stopTurn.run}>{props.stopTurn.label}</button> : null}
          <button ref={no} className="primary" onClick={props.onDismiss}>{props.dismissLabel}</button>
        </div>
      </section>
    </div>
  );
}
