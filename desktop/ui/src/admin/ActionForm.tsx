import { createContext, useContext, useEffect, useId, useRef, useState, type ReactNode } from "react";
import { copyText } from "../clipboard";
import { en } from "./english";
import { askAnchor, type AskAnchor } from "./ask/anchors";
import { fieldKey } from "./help/helpText";
import { AdminAnswerError, inputRisk, needsStepUp, type Action, type AdminTransport, type Inputs, type NodeInfo, type Request, type Result, type Session, type StepUpRequired } from "./transport";

// The last control focused at all and the last one outside a dialog: a dialog that appears after a wait
// opens with nothing focused.
let lastFocused: HTMLElement | null = null;
let lastOutside: HTMLElement | null = null;
if (typeof document !== "undefined") {
  document.addEventListener("focusin", event => {
    if (!(event.target instanceof HTMLElement)) return;
    lastFocused = event.target;
    if (!event.target.closest("dialog")) lastOutside = event.target;
  });
}

/**
 * Where to go back to. `direct` may sit in a dialog that stays open under this one (the Jobs drawer);
 * `outside` is for when that dialog went away with it (a confirmation replaced by the one-time answer).
 */
function currentOpener(): { direct: HTMLElement | null; outside: HTMLElement | null } {
  if (typeof document === "undefined") return { direct: null, outside: null };
  const active = document.activeElement;
  return { direct: active instanceof HTMLElement && active !== document.body ? active : lastFocused, outside: lastOutside };
}

/** Focus the control now, or once the reload that keeps it disabled ends, unless focus has moved on. */
function focusWhenEnabled(control: HTMLElement): void {
  control.focus();
  if (!control.matches(":disabled")) return;
  const watch = new MutationObserver(() => {
    if (control.matches(":disabled")) return;
    watch.disconnect();
    if (document.activeElement === document.body) control.focus();
  });
  watch.observe(control, { attributes: true, attributeFilter: ["disabled"] });
}

export function Dialog({ title, close, children, drawer, className = "", id, onKeyDown, describedBy }: {
  drawer?: boolean; title: string; close(): void; children: ReactNode; className?: string; id?: string;
  onKeyDown?: React.KeyboardEventHandler<HTMLDialogElement>; describedBy?: string;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  // Read while rendering: an autofocused field inside the dialog takes focus before any effect runs.
  const [opener] = useState(currentOpener);
  useEffect(() => {
    const element = dialog.current;
    element?.showModal();
    return () => {
      element?.close();
      // The node has already left the page here, so the browser cannot return focus by itself.
      const back = opener.direct?.isConnected ? opener.direct : opener.outside;
      if (back?.isConnected) focusWhenEnabled(back);
    };
  }, [opener]);
  return <dialog id={id} className={`admin-dialog ${className}`.trimEnd()} ref={dialog} data-drawer={drawer || undefined} aria-modal="true" aria-label={title}
    aria-describedby={describedBy} onKeyDown={onKeyDown} onCancel={event => { event.preventDefault(); close(); }}>
    <h2>{title}</h2>{children}
  </dialog>;
}

/** True only inside the sample-data preview: its password field is a sample, a live one is the account's own. */
export const AdminPreview = createContext(false);

/** Why a confirmation stopped before anything ran: a wrong proof, a lockout, no password to check, or no answer. */
export type Refusal = "proof" | "locked" | "noPassword" | "unavailable";

/** The confirmation's typed password or node name did not lead to a run; nothing ran. */
export class StepUpRefused extends Error {
  constructor(readonly reason: Refusal) { super(en.failed); }
}

// The confirmation's own fields are not page controls, so they carry no Ask anchor. A spread, so it fits a
// Field with or without the `anchor` prop the page anchors give it.
const unanchored: { anchor: Record<string, never> } = { anchor: {} };

function refusal(error: unknown, exchange: boolean): Refusal | undefined {
  const answer = error instanceof AdminAnswerError ? error : undefined;
  if (!exchange) {
    // A refused run is a refused proof only when the primary says so; a policy or role 403 stays an ordinary failure.
    if (answer?.refused === "step_up_locked") return "locked";
    if (answer?.refused === "step_up" || answer?.refused === "node_name") return "proof";
    return undefined;
  }
  // The step-up route refuses only a proof: 403 wrong or no password, 429 locked.
  if (answer?.status === 429) return "locked";
  if (answer?.status === 403) return answer.needsPassword ? "noPassword" : "proof";
  // The token exchange failed without a verdict (no answer, 503): the password was never judged.
  return "unavailable";
}

/**
 * One attempt: with a proof, trade it for a bound token first; the primary may still answer `stepUp required`.
 * Every failed exchange stops before `run`; a run that carried a proof is refused for it only when the primary names the proof.
 */
export async function submit(transport: AdminTransport, request: Request, proof?: string): Promise<Result | StepUpRequired> {
  let token: string | undefined;
  if (proof !== undefined) {
    try { token = await transport.stepUp(request, proof); } catch (error) { throw new StepUpRefused(refusal(error, true)!); }
  }
  try {
    return await transport.run(request, token);
  } catch (error) {
    const reason = proof === undefined ? undefined : refusal(error, false);
    throw reason ? new StepUpRefused(reason) : error;
  }
}

/**
 * `stepUp` is the primary's `stepUp required` answer: the password field shows whatever the input risk said.
 * Reading order: what happens and to whom, the password, then Cancel beside the button that names the action.
 * `verb` names the action and its target when the target is not the node; `refused` says why the last proof did not run.
 */
export function Confirmation({ action, inputs, node, accounts, stepUp, confirm, close, typed: phrase, box = phrase !== undefined, busy = false, fields = [], verb, details, refused }: {
  action: Action; inputs: Inputs; node: NodeInfo; accounts: boolean; stepUp?: boolean;
  confirm(proof: string, typed?: string, collected?: Inputs): void; close(): void;
  /** Ask Ragon box: also require typing this exact phrase (the affected object or node), unless the page already asks for the node's name. */
  typed?: { label: string; phrase: string };
  /** Ask Ragon box: the dialog belongs to the box (test ids), even when no phrase is asked. */
  box?: boolean;
  /** A submission is in flight: Cancel, Escape and a second confirmation wait for its answer. */
  busy?: boolean;
  /** Secret and file inputs this dialog collects with the page's own masked controls (never from the chat). */
  fields?: readonly string[];
  verb?: string; details?: ReactNode; refused?: Refusal;
}) {
  const [proof, setProof] = useState("");
  const preview = useContext(AdminPreview);
  const consequence = useId();
  const [typed, setTyped] = useState("");
  const [collected, setCollected] = useState<Inputs>({});
  const danger = stepUp === true || inputRisk(action, inputs) === "danger";
  const askPhrase = phrase !== undefined && !(danger && !accounts && phrase.phrase === node.name);
  const own = fields.filter(name => Object.hasOwn(action.inputs, name));
  const filled = own.every(name => {
    const kind = action.inputs[name].kind;
    return (typeof kind === "string" && kind.endsWith("?")) || collected[name] !== undefined;
  });
  const ready = !busy && filled && (!danger || (accounts ? proof.length > 0 : proof === node.name)) && (!askPhrase || typed === phrase.phrase);
  const dismiss = () => { if (!busy) close(); };
  return <Dialog title={action.label} close={dismiss} describedBy={consequence}>
    <div id={consequence}>
      <p>{action.effect(node.name, inputs)}</p>
      {action.cuts && <p>{en.disconnect(node.name)}</p>}
      {details}
    </div>
    {stepUp && <p role="status">{en.stepNeeded}</p>}
    {refused && <p role="alert">{refused === "proof" ? (accounts ? en.stepRefused : en.nameRefused) : en.refusal[refused]}</p>}
    <form aria-busy={busy || undefined} onSubmit={event => {
      event.preventDefault();
      if (ready) confirm(proof, askPhrase ? typed : danger && !accounts ? proof : undefined, own.length ? collected : undefined);
    }}>
      {own.map(name => <Field {...unanchored} key={name} kind={action.inputs[name].kind} label={action.inputs[name].label} value={collected[name]}
        picks={() => []} update={value => setCollected(current => {
          const next = { ...current };
          if (value === undefined) delete next[name]; else next[name] = value;
          return next;
        })} />)}
      {danger && <label>{accounts ? (preview ? en.password : en.accountPassword) : en.nameCheck(node.name)}
        <input required type={accounts ? "password" : "text"} autoComplete="off"
          data-testid={box && !accounts && !askPhrase ? "ask-confirm-typed" : undefined}
          onChange={event => setProof(event.target.value)} /></label>}
      {askPhrase && <label>{phrase.label}
        <input required type="text" value={typed} autoComplete="off" spellCheck={false} data-testid="ask-confirm-typed"
          onChange={event => setTyped(event.target.value)} /></label>}
      <div className="dialog-buttons">
        <button type="button" onClick={dismiss} disabled={busy} data-testid={box ? "ask-confirm-cancel" : undefined}>{en.cancel}</button>
        <button className={danger ? "danger-button" : "primary"} disabled={!ready}
          data-testid={box ? "ask-confirm" : undefined}>{verb ?? en.page(action.label, node.name)}</button>
      </div>
    </form>
  </Dialog>;
}

export type CopyOutcome = "idle" | "copied" | "failed";

export function selectElementContents(
  element: { focus?(): void; select?(): void; ownerDocument?: Document | null } | null | undefined,
): boolean {
  if (!element) return false;
  if (typeof element.select === "function") {
    element.focus?.();
    element.select();
    return true;
  }
  const doc = element.ownerDocument;
  const selection = doc?.getSelection?.();
  if (!doc || !selection) return false;
  const range = doc.createRange();
  range.selectNodeContents(element as unknown as Node);
  selection.removeAllRanges();
  selection.addRange(range);
  return true;
}

export async function attemptNamedCopy(
  value: string,
  copy: (text: string) => Promise<boolean> = copyText,
  fallbackTarget?: { focus?(): void; select?(): void; ownerDocument?: Document | null } | null,
): Promise<CopyOutcome> {
  try {
    const ok = await copy(value);
    if (ok) return "copied";
  } catch {
    // Fall through to manual selection recovery.
  }
  selectElementContents(fallbackTarget);
  return "failed";
}

export function OnceValueRow({
  label,
  value,
  initialState = "idle",
  copy = copyText,
}: {
  label: string;
  value: string;
  initialState?: CopyOutcome;
  copy?: (text: string) => Promise<boolean>;
}) {
  const [state, setState] = useState<CopyOutcome>(initialState);
  const outputRef = useRef<HTMLOutputElement>(null);
  return <section>
    <b>{label}</b> <output ref={outputRef}>{value}</output>
    <button
      type="button"
      data-admin-control={`once.copy.${label}`}
      onClick={() => {
        void attemptNamedCopy(value, copy, outputRef.current).then(setState);
      }}
    >
      {state === "copied" ? en.copiedNamedButton(label) : en.copyNamed(label)}
    </button>
    {state === "copied" && <p role="status">{en.copiedNamedStatus(label)}</p>}
    {state === "failed" && <>
      <p role="alert">{en.copyFailedStatus(label)}</p>
      <input
        type="text"
        readOnly
        value={value}
        aria-label={en.manualCopyLabel(label)}
        data-admin-control={`once.manual.${label}`}
        ref={el => { if (el) selectElementContents(el); }}
        onFocus={event => event.currentTarget.select()}
      />
    </>}
  </section>;
}

export function Once({
  values,
  close,
  initialCopyStates,
  copy,
}: {
  values: Record<string, string>;
  close(): void;
  initialCopyStates?: Record<string, CopyOutcome>;
  copy?: (text: string) => Promise<boolean>;
}) {
  return <Dialog title={en.once} close={close}><p>{en.onceHint}</p>
    {Object.entries(values).map(([label, value]) => <OnceValueRow
      key={label}
      label={label}
      value={value}
      initialState={initialCopyStates?.[label]}
      copy={copy}
    />)}
    <button type="button" onClick={close}>{en.close}</button>
  </Dialog>;
}

export function Field({ kind, label, value, picks, update, anchor = {} }: {
  kind: string | string[]; label: string; value: Inputs[string] | undefined; anchor?: AskAnchor | Record<string, never>;
  picks(list: string): string[]; update(value?: Inputs[string]): void;
}) {
  const type = typeof kind === "string" ? kind.replace(/\?$/, "") : "";
  const required = !(typeof kind === "string" && kind.endsWith("?"));
  const options = Array.isArray(kind) ? kind : type.startsWith("pick:") ? picks(type.slice(5)) : null;
  if (options) return <label>{label}<select {...anchor} aria-label={label} required={required} value={String(value ?? "")}
    onChange={event => update(event.target.value || undefined)}>
    <option value="">{en.choose}</option>{options.map(item => <option key={item}>{item}</option>)}</select></label>;
  if (type === "bool") return <label><input {...anchor} type="checkbox" checked={value === true}
    onChange={event => update(event.target.checked)} />{label}</label>;
  const upload = /^upload:(json|sshkey|bundle):(\d+)$/.exec(type);
  if (upload) return <label>{label}<input {...anchor} type="file" required={required}
    accept={upload[1] === "json" ? ".json" : undefined} onChange={event => {
      const file = event.target.files?.[0];
      const limit = Number(upload[2]);
      event.target.setCustomValidity(file && file.size > limit ? en.uploadLimit(limit) : "");
      update(file && file.size <= limit ? file : undefined);
    }} /></label>;
  const range = type === "port" ? ["1024", "65535"] : type.match(/^int:(-?\d+)\.\.(-?\d+)$/)?.slice(1);
  return <label>{label}<input {...anchor} type={range ? "number" : type === "secret" ? "password" : "text"}
    min={range?.[0]} max={range?.[1]} required={required} autoComplete="off"
    maxLength={type === "secret" ? 1024 : undefined} value={String(value ?? "")}
    onChange={event => update(event.target.value === "" ? undefined :
      range ? event.target.valueAsNumber : event.target.value)} /></label>;
}

export function ActionForm({ action, node, session, transport, openJob, unanchored }: {
  action: Action; node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void;
  /** A second form of an action already anchored on the page (Restart beside Start): no Ask anchors, so the
   * action's destination stays one control. */
  unanchored?: boolean;
}) {
  const anchorOf = (id: string) => unanchored ? {} : askAnchor(action.area, id);
  const [inputs, setInputs] = useState<Inputs>({});
  const [pending, setPending] = useState<Request>();
  const [required, setRequired] = useState(false);
  const [refused, setRefused] = useState<Refusal>();
  const [once, setOnce] = useState<Record<string, string>>();
  const [summary, setSummary] = useState("");
  const [busy, setBusy] = useState(false);
  const [greyed, setGreyed] = useState(false);
  const active = useRef(false);
  useEffect(() => { active.current = true; return () => { active.current = false; }; }, []);
  async function run(request: Request, proof?: string) {
    const asked = required;
    setPending(undefined);
    setRequired(false);
    setRefused(undefined);
    setBusy(true);
    try {
      const result = await submit(transport, request, proof);
      if (!active.current) return;
      if (needsStepUp(result)) {
        // Nothing ran. Ask for the password in the same dialog and send again; after a proof, say it was not accepted.
        setRequired(true);
        setRefused(proof === undefined ? undefined : "proof");
        setPending(request);
        return;
      }
      setSummary(result.summary);
      setOnce(result.once);
      if (result.greyed) {
        setGreyed(true);
        return;
      }
      if (result.job) openJob(result.job);
      setInputs({});
    } catch (error) {
      if (!active.current) return;
      if (error instanceof StepUpRefused) {
        // Nothing ran: the same dialog opens again, empty, with the reason.
        setRequired(asked);
        setRefused(error.reason);
        setPending(request);
        return;
      }
      setSummary(en.failed);
    }
    finally { if (active.current) setBusy(false); }
  }
  return <section className="admin-action" data-admin-action={action.id}>
    <form onSubmit={event => {
      event.preventDefault();
      if (busy || greyed) return;
      const values = { ...inputs };
      for (const [key, field] of Object.entries(action.inputs)) {
        if (field.kind === "bool" && values[key] === undefined) values[key] = false;
      }
      const request = { action: action.id, node: node.id, inputs: values };
      if (inputRisk(action, inputs) === "risky" || inputRisk(action, inputs) === "danger") setPending(request);
      else void run(request);
    }}>
      {Object.entries(action.inputs).map(([key, field]) => <Field key={key} {...field} value={inputs[key]}
        anchor={anchorOf(fieldKey(action.id, key))}
        picks={list => transport.picks(node.id, list)} update={value => setInputs(previous => {
          const next = { ...previous };
          if (value === undefined) delete next[key];
          else next[key] = value;
          return next;
        })} />)}
      <button {...anchorOf(action.id)} className={inputRisk(action, inputs) === "danger" ? "danger-button" : undefined} disabled={busy || greyed}>{action.label}</button>
    </form>
    <details><summary>{en.command}</summary><code>{action.command(Object.fromEntries(
      Object.entries(inputs).map(([key, value]) => [key, String(action.inputs[key].kind).startsWith("secret") ? "<secret>" : Array.isArray(value) ? value : typeof value === "object" ? "<file>" : value])
    ))}</code></details>
    {summary && <p role="status">{summary}</p>}
    {pending && <Confirmation action={action} inputs={pending.inputs} node={node} accounts={session.accounts} stepUp={required}
      refused={refused} close={() => { setPending(undefined); setRequired(false); setRefused(undefined); }}
      confirm={proof => void run(pending, required || inputRisk(action, pending.inputs) === "danger" ? proof : undefined)} />}
    {once && <Once values={once} close={() => setOnce(undefined)} />}
  </section>;
}
