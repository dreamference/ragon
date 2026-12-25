// The desktop window's own account (account.ts): the dialog that creates the first account or signs
// in, the note of a node whose first account is made elsewhere or that cannot be asked, and the
// header chip with the account's name and Sign out. Every word is the launcher's string table in
// the user's language. A labelled modal dialog: the first field has the focus, Enter sends, Escape
// steps back (or puts a note away), Tab stays in the dialog, an error is announced and sends the focus to its field, and the
// password fields are emptied after every answer.
import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";

import {
  checkForm, chipText, dismissible, nodeName, PASSWORD_CHANGE_REQUIRED, refusalText, say, WRONG_CREDENTIALS,
  type AccountState, type AccountView, type CompanyStartAnswer, type FieldName, type FormFields, type FormMode, type SignInAnswer,
} from "./account";

import { RagonMark } from "./icons";

export type Submit = (mode: FormMode, username: string, password: string) => Promise<SignInAnswer>;
export type Trust = (certificate: string) => Promise<{ ok: boolean; message: string | null }>;
type ReplacePassword = (username: string, password: string, newPassword: string) => Promise<SignInAnswer>;

/** The company-account choice: the main process starts the server's device-code login and opens the page. */
export interface Company {
  start: () => Promise<CompanyStartAnswer>;
  cancel: () => Promise<unknown>;
}

/** Where the company sign-in is: not started, waiting with the code to compare, or ended with a word. */
export interface CompanyStatus {
  code: string | null;
  error: string | null;
  busy: boolean;
  /** The server's id of the login this code belongs to: only its own completion ends the wait. */
  loginId?: string | null;
}

export const COMPANY_IDLE: CompanyStatus = { code: null, error: null, busy: false };

/** The server's `account/login/completed`, as the window saw it. */
export interface CompanyEnded {
  seq: number;
  success: boolean;
  loginId: string | null;
}

/** Whether a completion is the one of the login now waiting: a cancelled earlier login's is not. */
export function endsThisLogin(status: CompanyStatus, ended: CompanyEnded): boolean {
  return status.loginId != null && ended.loginId === status.loginId;
}

/** One press of the company button: the code to compare, or the reason it did not start. */
export async function pressCompany(text: Record<string, string>, company: Company): Promise<{ status: CompanyStatus; timeoutMs: number }> {
  let answer: CompanyStartAnswer;
  try {
    answer = await company.start();
  } catch (error) {
    answer = { ok: false, message: error instanceof Error ? error.message : String(error) };
  }
  if (answer.ok) return { status: { code: answer.userCode, error: null, busy: false, loginId: answer.loginId }, timeoutMs: answer.timeoutMs };
  return { status: { code: null, error: answer.message || say(text, "CompanyDenied"), busy: false }, timeoutMs: 0 };
}

/** What the dialog shows besides its fields: an error at a field, or the empty-password question. */
export interface FormStatus {
  mode: FormMode;
  changePassword?: true;
  error: string | null;
  field: FieldName | null;
  askEmpty: boolean;
  busy: boolean;
}

/**
 * One press of the dialog's button: the terminal's checks, then the server. Resolves with the next
 * status, whether the passwords are emptied, and whether the account is signed in.
 */
export async function pressSend(
  text: Record<string, string>, status: FormStatus, fields: FormFields, emptyConfirmed: boolean, submit: Submit,
  replacePassword?: ReplacePassword, currentPassword?: string,
): Promise<{ status: FormStatus; clear: boolean; done: boolean }> {
  const check = checkForm(status.changePassword ? "create" : status.mode, fields);
  if (check.kind === "error") return { status: { ...status, error: say(text, check.key), field: check.field, askEmpty: false, busy: false }, clear: false, done: false };
  if (check.kind === "askEmpty" && !emptyConfirmed) return { status: { ...status, error: null, field: null, askEmpty: true, busy: false }, clear: false, done: false };
  let answer: SignInAnswer;
  try {
    if (status.changePassword) {
      if (!replacePassword || currentPassword === undefined) throw new Error(say(text, "SignInHint"));
      answer = await replacePassword(check.username, currentPassword, fields.password);
    } else {
      answer = await submit(status.mode, check.username, fields.password);
    }
  } catch (error) {
    answer = { ok: false, code: null, message: error instanceof Error ? error.message : String(error) };
  }
  const reset: FormStatus = { mode: status.mode, error: null, field: null, askEmpty: false, busy: false };
  if (answer.ok) return { status: reset, clear: true, done: true };
  if (replacePassword && status.mode === "signIn" && !status.changePassword && answer.code === PASSWORD_CHANGE_REQUIRED) {
    return { status: { ...reset, changePassword: true, field: "password" }, clear: true, done: false };
  }
  const field: FieldName = status.mode === "create" && answer.code === -32002 ? "username" : "password";
  if (status.changePassword && answer.code !== WRONG_CREDENTIALS) reset.changePassword = true;
  return { status: { ...reset, error: refusalText(text, answer), field }, clear: true, done: false };
}

/**
 * Tab and Shift+Tab stay in the dialog (it is modal, and the gate cannot be put away): from the
 * last control Tab goes to the first, from the first Shift+Tab goes to the last. Returns the one
 * to focus, or null when the browser's own order already stays inside.
 */
export function wrapFocus<T>(items: readonly T[], active: unknown, back: boolean): T | null {
  if (items.length === 0) return null;
  const first = items[0];
  const last = items[items.length - 1];
  if (back) return active === first || !items.includes(active as T) ? last : null;
  return active === last || !items.includes(active as T) ? first : null;
}

const firstMode = (view: AccountView): FormMode => (view.kind === "createFirst" ? "create" : "signIn");

/** The yes to the replaced primary: null when it is trusted, else why not. */
export async function pressTrust(trust: Trust, certificate: string): Promise<string | null> {
  try {
    const answer = await trust(certificate);
    return answer.ok ? null : answer.message ?? "";
  } catch (error) {
    return error instanceof Error ? error.message : String(error);
  }
}

/** The one question about a replaced primary. "Not now" has the focus: Enter alone trusts nothing. */
export function ReplacedDialog(props: {
  state: AccountState;
  view: Extract<AccountView, { kind: "replaced" }>;
  trust: Trust;
  onTrusted: () => void;
  onDismiss: () => void;
  /** For the test renderer: the error to draw first. */
  initialError?: string;
}) {
  const { view } = props;
  const text = props.state.text;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(props.initialError ?? null);
  const no = useRef<HTMLButtonElement>(null);
  useEffect(() => { if (!busy) no.current?.focus(); }, [busy]);
  const yes = async () => {
    setBusy(true);
    setError(null);
    const failed = await pressTrust(props.trust, view.certificate);
    setBusy(false);
    if (failed === null) props.onTrusted();
    else setError(failed || say(text, "AccountsUnreachable"));
  };
  const keys = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Tab") {
      const next = wrapFocus([...event.currentTarget.querySelectorAll<HTMLElement>("button:not([disabled])")], document.activeElement, event.shiftKey);
      if (!next) return;
      event.preventDefault();
      next.focus();
    } else if (event.key === "Escape" && !busy) {
      event.preventDefault();
      props.onDismiss();
    }
  };
  return (
    <div className="dialog-backdrop" onKeyDown={keys}>
      <section className="dialog account-gate" role="alertdialog" aria-modal="true" aria-labelledby="account-title" aria-describedby="account-body" aria-busy={busy || undefined}>
        <header><RagonMark size={24} /><h2 id="account-title">{say(text, "ReplacedTitle", view.name)}</h2></header>
        <p id="account-body" className="dialog-note">{say(text, "ReplacedAsk", view.name)}</p>
        {error ? <p id="account-error" className="account-error" role="alert">{error}</p> : null}
        <div className="buttons dialog-buttons">
          <button disabled={busy} onClick={() => void yes()}>{say(text, "TrustAction")}</button>
          <button ref={no} className="primary" disabled={busy} onClick={props.onDismiss}>{say(text, "NotNowAction")}</button>
        </div>
      </section>
    </div>
  );
}

export function AccountGate(props: {
  state: AccountState;
  view: AccountView;
  submit: Submit;
  replacePassword?: ReplacePassword;
  onSignedIn: () => void;
  onRetry: () => void;
  onDismiss: () => void;
  /** The company-account choice; absent in a browser and an editor. */
  company?: Company;
  /** The server's `account/login/completed`, as the window saw it: a number that changes and whether it worked. */
  companyEnded?: CompanyEnded | null;
  /** For the test renderer: the status to draw first. */
  initial?: Partial<FormStatus>;
  initialCompany?: Partial<CompanyStatus>;
}) {
  const { state, view } = props;
  const text = state.text;
  const node = nodeName(state);
  const [status, setStatus] = useState<FormStatus>({ mode: firstMode(view), error: null, field: null, askEmpty: false, busy: false, ...props.initial });
  const [fields, setFields] = useState<FormFields>({ username: "", password: "", confirm: "" });
  const inputs = { username: useRef<HTMLInputElement>(null), password: useRef<HTMLInputElement>(null), confirm: useRef<HTMLInputElement>(null) };
  const [companyStatus, setCompanyStatus] = useState<CompanyStatus>({ ...COMPANY_IDLE, ...props.initialCompany });
  const companyTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const companyButton = useRef<HTMLButtonElement>(null);
  const currentPassword = useRef<string | undefined>(undefined);
  const askButton = useRef<HTMLButtonElement>(null);
  const note = useRef<HTMLButtonElement>(null);
  // The focus follows the dialog: to the field an error names, to the question, else the first field.
  useEffect(() => {
    if (status.busy) return;
    if (status.askEmpty) askButton.current?.focus();
    else (inputs[status.field ?? "username"].current ?? note.current)?.focus();
  }, [status.askEmpty, status.field, status.mode, status.busy, status.error]);

  const stopTimer = () => {
    if (companyTimer.current) clearTimeout(companyTimer.current);
    companyTimer.current = null;
  };
  useEffect(() => stopTimer, []);
  // The server said the login is over: a failure ends the wait with a word; a success is the account's own update.
  useEffect(() => {
    const ended = props.companyEnded;
    if (!ended || !endsThisLogin(companyStatus, ended)) return;
    stopTimer();
    setCompanyStatus({ code: null, error: ended.success ? null : say(text, "CompanyDenied"), busy: false });
  }, [props.companyEnded?.seq]);
  const startCompany = async () => {
    if (!props.company || companyStatus.busy || companyStatus.code) return;
    setCompanyStatus({ ...COMPANY_IDLE, busy: true });
    const next = await pressCompany(text, props.company);
    setCompanyStatus(next.status);
    if (next.status.code && next.timeoutMs > 0) {
      stopTimer();
      companyTimer.current = setTimeout(() => {
        void props.company?.cancel();
        setCompanyStatus({ code: null, error: say(text, "CompanyTimedOut"), busy: false });
      }, next.timeoutMs);
    }
  };
  const cancelCompany = () => {
    stopTimer();
    void props.company?.cancel();
    setCompanyStatus(COMPANY_IDLE);
    companyButton.current?.focus();
  };

  const close = dismissible(view) ? props.onDismiss : null;
  const keys = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Tab") {
      const items = [...event.currentTarget.querySelectorAll<HTMLElement>("input:not([disabled]), button:not([disabled])")];
      const next = wrapFocus(items, document.activeElement, event.shiftKey);
      if (next) {
        event.preventDefault();
        next.focus();
      }
      return;
    }
    if (event.key !== "Escape" || status.busy) return;
    event.preventDefault();
    if (companyStatus.code) cancelCompany();
    else if (status.askEmpty) setStatus({ ...status, askEmpty: false, field: "password" });
    else if (view.kind === "signIn" && (status.mode === "create" || status.changePassword)) switchMode("signIn");
    else close?.();
  };
  const switchMode = (mode: FormMode) => {
    currentPassword.current = undefined;
    setFields({ username: fields.username, password: "", confirm: "" });
    setStatus({ mode, error: null, field: null, askEmpty: false, busy: false });
  };
  const send = async (emptyConfirmed: boolean) => {
    if (status.busy) return;
    setStatus({ ...status, busy: true, error: null });
    const next = await pressSend(text, status, fields, emptyConfirmed, props.submit, props.replacePassword, currentPassword.current);
    if (next.clear) {
      if (!next.status.changePassword) currentPassword.current = undefined;
      else if (!status.changePassword) currentPassword.current = fields.password;
      setFields((current) => ({ ...current, password: "", confirm: "" }));
    }
    setStatus(next.status);
    if (next.done) props.onSignedIn();
  };
  const onSubmit = (event: FormEvent) => {
    event.preventDefault();
    void send(false);
  };

  if (view.kind === "remoteSetup" || view.kind === "unreachable" || view.kind === "passwordUnavailable") {
    const body = view.kind === "remoteSetup" ? say(text, "FirstAccountElsewhere", node) : view.kind === "passwordUnavailable" ? say(text, "DeviceHint") : `${say(text, "AccountsUnreachable")} ${view.error}`;
    return (
      <div className="dialog-backdrop" onKeyDown={keys}>
        <section className="dialog account-gate" role="dialog" aria-modal="true" aria-labelledby="account-title" aria-describedby="account-body">
          <header><RagonMark size={24} /><h2 id="account-title">{say(text, "AccountLabel")}</h2></header>
          <p id="account-body" className="dialog-note" role={view.kind === "unreachable" ? "alert" : undefined}>{body}</p>
          <div className="buttons dialog-buttons">
            <button ref={note} className="primary" onClick={props.onRetry}>{say(text, "RetryAction")}</button>
            <button onClick={props.onDismiss}>{say(text, "NotNowAction")}</button>
          </div>
        </section>
      </div>
    );
  }

  const create = status.mode === "create";
  const change = status.changePassword === true;
  const first = view.kind === "createFirst";
  const companyOffered = Boolean(props.company) && state.company === true && view.kind === "signIn" && !create;
  const title = first ? say(text, "CreateFirstTitle", node) : create ? say(text, "CreateTitle", node) : say(text, "SignInTitle", node);
  const hint = first ? say(text, "CreateFirstHint", node) : create ? say(text, "CreateHint") : say(text, "SignInHint");
  const invalid = (field: FieldName) => (status.error && status.field === field ? true : undefined);
  const describedBy = (field: FieldName) => (status.error && status.field === field ? "account-error" : undefined);
  const field = (name: FieldName, label: string, type: "text" | "password", autoComplete: string) => (
    <label className="field" htmlFor={`account-${name}`}>
      <span>{say(text, label)}</span>
      <input ref={inputs[name]} id={`account-${name}`} name={name} type={type} autoComplete={autoComplete} spellCheck={false} autoCapitalize="off"
        required={name === "username"} maxLength={name === "username" ? 32 : change ? 256 : 1024} value={fields[name]} disabled={status.busy}
        aria-invalid={invalid(name)} aria-describedby={describedBy(name)}
        onChange={(event) => setFields({ ...fields, [name]: event.target.value })} />
    </label>
  );
  return (
    <div className="dialog-backdrop" onKeyDown={keys}>
      <section className="dialog account-gate" role="dialog" aria-modal="true" aria-labelledby="account-title" aria-describedby={change ? undefined : "account-hint"} aria-busy={status.busy || undefined}>
        <header><RagonMark size={24} /><h2 id="account-title">{title}</h2></header>
        {change ? null : <p id="account-hint" className="dialog-note">{hint}</p>}
        {status.askEmpty ? (
          <div className="account-ask" role="alertdialog" aria-labelledby="account-ask">
            <p id="account-ask">{say(text, "EmptyPasswordAsk")}</p>
            <div className="buttons dialog-buttons">
              <button ref={askButton} className="primary" onClick={() => void send(true)}>{say(text, "ContinueAction")}</button>
              <button onClick={() => setStatus({ ...status, askEmpty: false, field: "password" })}>{say(text, "BackAction")}</button>
            </div>
          </div>
        ) : (
          <form onSubmit={onSubmit} noValidate>
            {change ? null : field("username", "FieldUsername", "text", "username")}
            {field("password", change ? "FieldNewPassword" : "FieldPassword", "password", create || change ? "new-password" : "current-password")}
            {create || change ? field("confirm", "FieldConfirmPassword", "password", "new-password") : null}
            {status.error ? <p id="account-error" className="account-error" role="alert">{status.error}</p> : null}
            {status.busy ? <p className="dialog-note" aria-live="polite">{say(text, "SigningIn")}</p> : null}
            <div className="buttons dialog-buttons">
              <button type="submit" className="primary" disabled={status.busy}>{say(text, create ? "CreateAction" : "SignInAction")}</button>
              {view.kind === "signIn" ? (
                <button type="button" className="link-button" disabled={status.busy} onClick={() => switchMode(create || change ? "signIn" : "create")}>
                  {say(text, change ? "BackAction" : create ? "SignInInstead" : "CreateInstead")}
                </button>
              ) : null}
            </div>
          </form>
        )}
        {companyOffered && !status.askEmpty ? (
          <div className="account-company">
            {companyStatus.code ? (
              <>
                <p className="account-code" role="status" aria-live="polite">{say(text, "CompanyCode", companyStatus.code)}</p>
                <p className="dialog-note">{say(text, "CompanyWaiting")}</p>
                <div className="buttons dialog-buttons"><button type="button" onClick={cancelCompany}>{say(text, "CompanyCancel")}</button></div>
              </>
            ) : (
              <>
                {companyStatus.error ? <p className="account-error" role="alert">{companyStatus.error}</p> : null}
                <div className="buttons dialog-buttons">
                  <button ref={companyButton} type="button" disabled={status.busy || companyStatus.busy} onClick={() => void startCompany()}>{say(text, "CompanySignIn")}</button>
                </div>
              </>
            )}
          </div>
        ) : null}
      </section>
    </div>
  );
}

/** The header's chip: the account's name and role, and Sign out. */
export function AccountChip(props: { state: AccountState; view: Extract<AccountView, { kind: "signedIn" }>; onSignOut: () => void; busy?: boolean }) {
  const text = props.state.text;
  const label = chipText(props.state, props.view);
  return (
    <span className="chip account-chip" role="group" aria-label={say(text, "AccountLabel")} title={say(text, "SignedInOnly", nodeName(props.state))}>
      <span className="account-name">{label}</span>
      <button className="link-button" disabled={props.busy} onClick={props.onSignOut}>{say(text, "SignOutAction")}</button>
    </span>
  );
}

/**
 * The avatar at the top right and its menu (APP_UI_MATCH R9, R26): the account line, Settings, and
 * Log out. It takes over from the header's "Signed in as" chip and Sign out button.
 */
export function AccountMenu(props: { state: AccountState; view: Extract<AccountView, { kind: "signedIn" }>; onSignOut: () => void; onSettings: () => void; settingsKey: string; busy?: boolean; shownTheme?: "light" | "dark"; onToggleTheme?: () => void }) {
  const [open, setOpen] = useState(false);
  const text = props.state.text;
  const initial = props.view.user.slice(0, 1).toUpperCase() || "?";
  return (
    <span className="menu-anchor avatar-anchor">
      <button className="icon avatar-button" aria-label={say(text, "AccountLabel")} aria-haspopup="menu" aria-expanded={open} title={say(text, "SignedInOnly", nodeName(props.state))} onClick={() => setOpen(!open)}>
        <span className="avatar" aria-hidden="true">{initial}</span>
      </button>
      {open ? (
        <span className="menu avatar-menu" role="menu" aria-label={say(text, "AccountLabel")} onKeyDown={(event) => event.key === "Escape" && setOpen(false)} onClick={() => setOpen(false)}>
          <span className="menu-line account-line" role="presentation" data-account-user={props.view.user}>{chipText(props.state, props.view)}</span>
          <button role="menuitem" onClick={props.onSettings}>Settings<span className="menu-key">{props.settingsKey}</span></button>
          {props.onToggleTheme ? <button role="menuitem" onClick={props.onToggleTheme}>{props.shownTheme === "dark" ? "Light theme" : "Dark theme"}</button> : null}
          <button role="menuitem" disabled={props.busy} onClick={props.onSignOut}>Log out</button>
        </span>
      ) : null}
    </span>
  );
}
