import { createContext, useContext, useEffect, useId, useRef, useState, type ReactNode } from "react";
import { copyText } from "../clipboard";
import { translate } from "../i18n";
import { en } from "./english";
import { askAnchor, type AskAnchor } from "./ask/anchors";
import { fieldKey } from "./help/helpText";
import { Help } from "./help/Help";
import { nodeCommand } from "./nodeCommands";
import { AdminAnswerError, AdminRunOutcomeUnknown, AskAdvisorError, AskModeUnknownError, InsecureOriginError, inputRisk, needsStepUp, typedNodeName, type Action, type AdminTransport, type Inputs, type NodeInfo, type Request, type Result, type Session, type StepUpRequired } from "./transport";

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
export type Refusal = "proof" | "locked" | "noPassword" | "unavailable" | "insecureOrigin";

/** The confirmation's typed password or node name did not lead to a run; nothing ran. */
export class StepUpRefused extends Error {
  constructor(readonly reason: Refusal) { super(en.failed); }
}

/** What a failed action says. The primary's own reason is worded here, in the admin's language. */
export function failure(error: unknown): string {
  switch (error instanceof AdminAnswerError ? error.refused : undefined) {
    case "no_link_address": return en.noLinkAddress;
    case "no_link_certificate": return en.noLinkCertificate;
    case "no_link_name": return en.noLinkName;
    case "no_link_proxy": return en.noLinkProxy;
    default: return en.failed;
  }
}

function refusal(error: unknown, exchange: boolean): Refusal | undefined {
  const answer = error instanceof AdminAnswerError ? error : undefined;
  // A plain-http page on a LAN address has no Web Crypto: the proof is never built, so say why instead of "try again".
  if (exchange && error instanceof InsecureOriginError) return "insecureOrigin";
  if (!exchange) {
    // A refused run is a refused proof only when the primary says so; a policy or role 403 stays an ordinary failure.
    if (answer?.refused === "step_up_locked") return "locked";
    if (answer?.refused === "no_password") return "noPassword";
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
    try { token = await transport.stepUp(request, proof); } catch (error) {
      // Ask's step-up held back unsent (an advisor node, or its mode unread) is not a refused proof: the card says so.
      if (error instanceof AskAdvisorError || error instanceof AskModeUnknownError) throw error;
      throw new StepUpRefused(refusal(error, true)!);
    }
  }
  try {
    return await transport.run(request, token);
  } catch (error) {
    const reason = proof === undefined ? undefined : refusal(error, false);
    throw reason ? new StepUpRefused(reason) : error;
  }
}

// The confirmation's own fields are not page controls, so they carry no Ask anchor. A spread, so it fits a
// Field with or without the `anchor` prop the page anchors give it.
const unanchored: { anchor: Record<string, never> } = { anchor: {} };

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
  // A protection switched off: with accounts on, the node's name is typed besides the password (owner Q76b);
  // with accounts off the name is the proof itself. The Ask box asks for it as its phrase.
  const named = phrase === undefined && accounts && danger && typedNodeName(action.id, inputs);
  const [name, setName] = useState("");
  const own = fields.filter(name => Object.hasOwn(action.inputs, name));
  const filled = own.every(name => {
    const kind = action.inputs[name].kind;
    return (typeof kind === "string" && kind.endsWith("?")) || collected[name] !== undefined;
  });
  const ready = !busy && filled && (!danger || (accounts ? proof.length > 0 : proof === node.name)) && (!askPhrase || typed === phrase.phrase) && (!named || name.trim() === node.name);
  const dismiss = () => { if (!busy) close(); };
  // Ask Ragon box: what the conformance driver reads before typing (rel11-ask-conf): the phrase to type, whether a
  // typed field exists and is still empty, whether the password step-up is shown or the node asked for it, and
  // whether Confirm is enabled. Only the trusted page's own values; nothing the administrator types is echoed.
  const typedPhrase = askPhrase ? phrase.phrase : danger && !accounts ? node.name : undefined;
  const typedEmpty = (askPhrase ? typed === "" : true) && (danger && !accounts ? proof === "" : true);
  const driverState = {
    "data-testid": "ask-confirm-form",
    "data-phrase": typedPhrase,
    "data-typed": typedPhrase === undefined ? "none" : typedEmpty ? "empty" : "filled",
    "data-step-up": danger && accounts ? "shown" : "none",
    "data-step-needed": stepUp === true ? "yes" : "no",
    "data-ready": ready ? "yes" : "no",
  };
  return <Dialog title={translate(action.label)} close={dismiss} describedBy={consequence}>
    <div id={consequence}>
      <p>{action.effect(node.name, inputs)}</p>
      {action.cuts && <p>{en.disconnect(node.name)}</p>}
      {details}
    </div>
    {stepUp && <p role="status" data-testid={box ? "ask-step-needed" : undefined}>{en.stepNeeded}</p>}
    {refused && <p role="alert">{refused === "proof" ? (accounts ? en.stepRefused : en.nameRefused) : en.refusal[refused]}</p>}
    <form aria-busy={busy || undefined} {...(box && driverState)} onSubmit={event => {
      event.preventDefault();
      if (ready) confirm(proof, askPhrase ? typed : named ? name.trim() : danger && !accounts ? proof : undefined, own.length ? collected : undefined);
    }}>
      {own.map(name => <Field {...unanchored} key={name} id={`confirm-${name}`} kind={action.inputs[name].kind} label={action.inputs[name].label} value={collected[name]}
        picks={() => []} update={value => setCollected(current => {
          const next = { ...current };
          if (value === undefined) delete next[name]; else next[name] = value;
          return next;
        })} />)}
      {danger && <label>{accounts ? (preview ? en.password : en.accountPassword) : en.nameCheck(node.name)}
        <input required type={accounts ? "password" : "text"} value={accounts ? undefined : proof} autoComplete="off"
          data-testid={box ? accounts ? "ask-step-up" : askPhrase ? "ask-confirm-name" : "ask-confirm-typed" : undefined}
          data-phrase={box && !accounts ? node.name : undefined}
          onChange={event => setProof(event.target.value)} /></label>}
      {named && <label>{en.nameCheck(node.name)}
        <input required type="text" value={name} autoComplete="off" spellCheck={false} data-testid="confirm-node-name"
          onChange={event => setName(event.target.value)} /></label>}
      {askPhrase && <label>{phrase.label}
        <input required type="text" value={typed} autoComplete="off" spellCheck={false} data-testid="ask-confirm-typed" data-phrase={phrase.phrase}
          onChange={event => setTyped(event.target.value)} /></label>}
      <div className="dialog-buttons">
        <button type="button" onClick={dismiss} disabled={busy} data-testid={box ? "ask-confirm-cancel" : undefined}>{en.cancel}</button>
        <button className={danger ? "danger-button" : "primary"} disabled={!ready}
          data-testid={box ? "ask-confirm" : undefined}>{(verb ? translate(verb) : undefined) ?? en.page(translate(action.label), node.name)}</button>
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

/** What a field's `kind` says about it: required or optional, accepted range, length or file size. */
export interface FieldRules { required: boolean; type: string; choice: boolean; range?: [number, number]; maxLength?: number; upload?: number }

export function fieldRules(kind: string | string[]): FieldRules {
  if (Array.isArray(kind)) return { required: true, type: "", choice: true };
  const type = kind.replace(/\?$/, "");
  const ints = type.match(/^int:(-?\d+)\.\.(-?\d+)$/);
  const range: [number, number] | undefined = type === "port" ? [1024, 65535] : ints ? [Number(ints[1]), Number(ints[2])] : undefined;
  const text = /^text:(\d+)$/.exec(type);
  const upload = /^upload:(?:json|sshkey|bundle):(\d+)$/.exec(type);
  return {
    required: !kind.endsWith("?"), type, range,
    choice: type.startsWith("pick:") || type.startsWith("one:"),
    maxLength: type === "secret" ? 1024 : text ? Number(text[1]) : undefined,
    upload: upload ? Number(upload[1]) : undefined,
  };
}

/** The fixed choices a kind names itself (a list, or `one:a|b`); `pick:` lists come from the node instead. */
export function fixedChoices(kind: string | string[]): string[] | undefined {
  if (Array.isArray(kind)) return kind;
  const type = kind.replace(/\?$/, "");
  return type.startsWith("one:") ? type.slice(4).split("|") : undefined;
}

/** A number input's draft: empty is "not given", text the browser cannot read as a number is NaN (an error), never "not given". */
export function numberInput(target: { value: string; valueAsNumber: number; validity?: { badInput?: boolean } }): number | undefined {
  if (target.validity?.badInput) return Number.NaN;
  return target.value === "" ? undefined : target.valueAsNumber;
}

/** The accepted range or format, shown under the field before anything is typed. */
export function fieldHint(kind: string | string[]): string | undefined {
  const rules = fieldRules(kind);
  if (rules.range) return rules.type === "port" ? en.fieldPort(...rules.range) : en.fieldRange(...rules.range);
  if (rules.type === "time") return en.fieldTime;
  if (rules.upload !== undefined) return en.fieldUpload(rules.upload);
  if (rules.maxLength !== undefined && rules.type !== "secret") return en.fieldLength(rules.maxLength);
  return undefined;
}

/** The one problem of a field's draft value, or nothing: checked before anything is sent. */
export function fieldProblem(kind: string | string[], label: string, value: Inputs[string] | undefined): string | undefined {
  const rules = fieldRules(kind);
  if (rules.type === "bool") return undefined;
  const empty = value === undefined || value === "" || (Array.isArray(value) && value.length === 0);
  if (empty) return rules.required ? (rules.choice || rules.upload !== undefined ? en.fieldChoose(label) : en.fieldEnter(label)) : undefined;
  const fixed = fixedChoices(kind);
  if (fixed && !(typeof value === "string" && fixed.includes(value))) return en.fieldChoose(label);
  if (rules.range) {
    const number = typeof value === "number" ? value : Number(value);
    if (!Number.isInteger(number) || number < rules.range[0] || number > rules.range[1]) return en.fieldRangeError(...rules.range);
  }
  if (rules.type === "time" && !(typeof value === "string" && /^([01]\d|2[0-3]):[0-5]\d$/.test(value))) return en.fieldTimeError;
  if (rules.maxLength !== undefined && typeof value === "string" && value.length > rules.maxLength) return en.fieldLengthError(rules.maxLength);
  return undefined;
}

/** Every field's problem keyed by input name; empty when the draft may be sent. */
export function formProblems(action: Pick<Action, "inputs">, inputs: Inputs): Record<string, string> {
  const problems: Record<string, string> = {};
  for (const [key, field] of Object.entries(action.inputs)) {
    const problem = fieldProblem(field.kind, field.label, inputs[key]);
    if (problem) problems[key] = problem;
  }
  return problems;
}

/** A refusal, a greyed answer or `ok: false` keeps the draft so the person can correct it; only a done action clears it. */
export function keepsDraft(result: Result): boolean {
  return result.ok === false || result.refused !== undefined || result.greyed === true;
}

/** The parts every field shares: persistent label, visible required marker, range hint, help link and its own error. */
export function FieldFrame({ id, label, required, hint, help, error, children }: {
  id: string; label: string; required: boolean; hint?: string; help?: ReactNode; error?: string; children: ReactNode;
}) {
  return <div className="admin-field" data-field={id} data-invalid={error ? "true" : undefined}>
    <label>{label}{required && <> <span className="admin-required" aria-hidden="true">{en.fieldRequired}</span></>}{children}</label>
    {hint && <p className="admin-help" id={`${id}-hint`}>{hint}</p>}
    {help}
    {error && <p className="admin-field-error" id={`${id}-error`} role="alert">{error}</p>}
  </div>;
}

/** The ids a control names in `aria-describedby`: its hint and its error when shown. */
export function describedBy(id: string, hint?: string, error?: string): string | undefined {
  return [hint && `${id}-hint`, error && `${id}-error`].filter(Boolean).join(" ") || undefined;
}

export function Field({ id: given, kind, label, value, picks, update, error, help, report, anchor = {} }: {
  id?: string; kind: string | string[]; label: string; value: Inputs[string] | undefined;
  picks(list: string): string[]; update(value?: Inputs[string]): void;
  error?: string; help?: ReactNode; report?(problem?: string): void; anchor?: AskAnchor | Record<string, never>;
}) {
  const own = useId();
  const id = given ?? own;
  const rules = fieldRules(kind);
  const { type, required } = rules;
  const hint = fieldHint(kind);
  const aria = { "aria-invalid": error ? true : undefined, "aria-describedby": describedBy(id, hint, error), "aria-required": required || undefined };
  const options = fixedChoices(kind) ?? (type.startsWith("pick:") ? picks(type.slice(5)) : null);
  label = translate(label);
  if (type === "bool") return <div className="admin-field" data-field={id}><label><input {...anchor} type="checkbox" checked={value === true}
    onChange={event => update(event.target.checked)} />{label}</label>{help}</div>;
  const frame = (control: ReactNode) => <FieldFrame id={id} label={label} required={required} hint={hint} help={help} error={error}>{control}</FieldFrame>;
  if (options) return frame(<select {...anchor} aria-label={label} required={required} value={String(value ?? "")} {...aria}
    onChange={event => update(event.target.value || undefined)}>
    <option value="">{en.choose}</option>{options.map(item => <option key={item} value={item}>{Object.hasOwn(en.options, item) ? en.options[item] : item}</option>)}</select>);
  if (rules.upload !== undefined) return frame(<input {...anchor} type="file" required={required} {...aria}
    accept={type.startsWith("upload:json") ? ".json" : undefined} onChange={event => {
      const file = event.target.files?.[0];
      const limit = rules.upload!;
      const tooBig = Boolean(file && file.size > limit);
      event.target.setCustomValidity(tooBig ? en.uploadLimit(limit) : "");
      report?.(tooBig ? en.uploadLimit(limit) : undefined);
      update(file && !tooBig ? file : undefined);
    }} />);
  const range = rules.range;
  return frame(<input {...anchor} type={range ? "number" : type === "secret" ? "password" : type === "time" ? "time" : "text"}
    min={range?.[0]} max={range?.[1]} required={required} autoComplete="off" {...aria}
    maxLength={rules.maxLength} value={value === undefined || (typeof value === "number" && Number.isNaN(value)) ? "" : String(value)}
    onChange={event => update(range ? numberInput(event.target) : event.target.value === "" ? undefined : event.target.value)} />);
}

/** What to type on the node, in place of the form of an action the web server refuses (nodeCommands.ts). */
export function NodeCommand({ action, label = action.label, node, command, unanchored }: {
  action: Pick<Action, "id" | "area" | "label">; label?: string; node: NodeInfo; command: string; unanchored?: boolean;
}) {
  return <section className="admin-action" data-admin-command={action.id} {...(unanchored ? {} : askAnchor(action.area, action.id))}>
    <OnceValueRow label={translate(label)} value={command} />
    <p>{en.typeOnNode(node.name)}</p>
  </section>;
}

interface ActionFormProps {
  action: Action; node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void;
  /** A second form of an action already anchored on the page (Restart beside Start): no Ask anchors, so the
   * action's destination stays one control. */
  unanchored?: boolean;
  /** Validated inputs supplied by a page for an action with no editable fields. */
  fixedInputs?: Inputs;
}

export function ActionForm(props: ActionFormProps) {
  const command = nodeCommand(props.action);
  if (command === undefined) return <RunnableForm {...props} />;
  const { action, node, unanchored, fixedInputs } = props;
  // Fixed inputs are part of what the person types, and their effect is said here: no dialog follows.
  return <>
    <NodeCommand {...{ action, node, unanchored }} command={fixedInputs ? action.command(fixedInputs) : command} />
    {fixedInputs && <p>{action.effect(node.name, fixedInputs)}</p>}
  </>;
}

function RunnableForm({ action, node, session, transport, openJob, unanchored, fixedInputs }: ActionFormProps) {
  const anchorOf = (id: string) => unanchored ? {} : askAnchor(action.area, id);
  const [inputs, setInputs] = useState<Inputs>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [pending, setPending] = useState<Request>();
  const [required, setRequired] = useState(false);
  const [refused, setRefused] = useState<Refusal>();
  const [once, setOnce] = useState<Record<string, string>>();
  const [summary, setSummary] = useState("");
  const [notDone, setNotDone] = useState(false);
  const [busy, setBusy] = useState(false);
  const [greyed, setGreyed] = useState(false);
  const active = useRef(false);
  const form = useRef<HTMLFormElement>(null);
  useEffect(() => { active.current = true; return () => { active.current = false; }; }, []);
  async function run(request: Request, proof?: string) {
    const asked = required;
    setPending(undefined);
    setRequired(false);
    setRefused(undefined);
    setBusy(true);
    setNotDone(false);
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
      if (keepsDraft(result)) {
        setNotDone(true);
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
      if (error instanceof AdminRunOutcomeUnknown) {
        setSummary(error.message);
        return;
      }
      setSummary(failure(error));
      setNotDone(true);
    }
    finally { if (active.current) setBusy(false); }
  }
  const base = `admin-field-${node.id}-${action.id}`.replace(/[^A-Za-z0-9_-]/g, "-");
  return <section className="admin-action" data-admin-action={action.id}>
    <form ref={form} noValidate onSubmit={event => {
      event.preventDefault();
      if (busy || greyed) return;
      const problems = formProblems(action, inputs);
      setErrors(problems);
      const first = Object.keys(problems)[0];
      if (first) {
        setSummary(en.fieldCheck);
        setNotDone(true);
        form.current?.querySelector<HTMLElement>(`[data-field="${base}-${first}"] input, [data-field="${base}-${first}"] select`)?.focus();
        return;
      }
      setSummary("");
      setNotDone(false);
      const values = { ...inputs, ...fixedInputs };
      for (const [key, field] of Object.entries(action.inputs)) {
        if (field.kind === "bool" && values[key] === undefined) values[key] = false;
      }
      const request = { action: action.id, node: node.id, inputs: values };
      const risk = inputRisk(action, values);
      if (risk === "risky" || risk === "danger") setPending(request);
      else void run(request);
    }}>
      {Object.entries(action.inputs).map(([key, field]) => <Field key={key} id={`${base}-${key}`} {...field} value={inputs[key]}
        anchor={anchorOf(fieldKey(action.id, key))}
        error={errors[key]} help={<Help action={action} field={key} />}
        report={problem => setErrors(previous => {
          const next = { ...previous };
          if (problem) next[key] = problem;
          else delete next[key];
          return next;
        })}
        picks={list => transport.picks(node.id, list)} update={value => {
          setErrors(previous => {
            if (!(key in previous)) return previous;
            const next = { ...previous };
            delete next[key];
            return next;
          });
          setInputs(previous => {
            const next = { ...previous };
            if (value === undefined) delete next[key];
            else next[key] = value;
            return next;
          });
        }} />)}
      <button {...anchorOf(action.id)} className={inputRisk(action, fixedInputs ?? inputs) === "danger" ? "danger-button" : undefined} disabled={busy || greyed}>{translate(action.label)}</button>
    </form>
    <details><summary>{en.command}</summary><code>{action.command(fixedInputs ?? Object.fromEntries(
      Object.entries(inputs).map(([key, value]) => [key, String(action.inputs[key].kind).startsWith("secret") ? "<secret>" : Array.isArray(value) ? value : typeof value === "object" ? "<file>" : value])
    ))}</code></details>
    {summary && <p role={notDone ? "alert" : "status"}>{summary}{notDone && summary !== en.fieldCheck && <> {en.notDone}</>}</p>}
    {pending && <Confirmation action={action} inputs={pending.inputs} node={node} accounts={session.accounts} stepUp={required}
      details={fixedInputs && <p><code>{action.command(pending.inputs)}</code></p>}
      refused={refused} close={() => { setPending(undefined); setRequired(false); setRefused(undefined); }}
      confirm={(proof, typed) => void run(typed !== undefined && typedNodeName(action.id, pending.inputs) ? { ...pending, nodeName: typed } : pending,
        required || inputRisk(action, pending.inputs) === "danger" ? proof : undefined)} />}
    {once && <Once values={once} close={() => setOnce(undefined)} />}
  </section>;
}
