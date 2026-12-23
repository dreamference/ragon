import { useEffect, useState } from "react";
import { copyText } from "../../../clipboard";
import { Confirmation, Dialog, submit } from "../../ActionForm";
import { askAnchor, askRow } from "../../ask/anchors";
import { en } from "../../english";
import { needsStepUp, type Action, type AdminTransport, type NodeInfo, type Request, type Session } from "../../transport";
import { formatEpochUtc } from "../accounts/accounts";
import { signinText as text } from "./english";
import {
  autoRequest,
  intervalRequest,
  isWayBack,
  loadSignin,
  modeRequest,
  personRequest,
  recheckNowRequest,
  recheckOffRequest,
  recheckPlainRequest,
  requiredAvailable,
  rotateRequest,
  secretRequest,
  signinModes,
  simpleRequest,
  stageRequest,
  type SigninMode,
  type SigninSnapshot,
} from "./signin";

type Pending = { request: Request; action: Action };

const modeLabel = (mode: SigninMode): string => ({ off: text.modeOff, optional: text.modeOptional, required: text.modeRequired })[mode];
const onceLabel = (key: string): string | undefined => key === "link" ? text.testLink : key === "password" ? text.tempPasswordOnce : undefined;

export function SigninOnceDialog({ values, close }: { values: Record<string, string>; close(): void }) {
  const [copied, setCopied] = useState<string>();
  return <Dialog title={text.once} close={close}>
    <p>{en.onceHint}</p>
    {Object.entries(values).map(([key, value]) => <section key={key}>
      <b>{onceLabel(key) ?? key}</b> <output>{value}</output>
      <button type="button" onClick={() => void copyText(value).then(ok => setCopied(ok ? key : undefined))}>
        {copied === key ? text.copied : text.copy}
      </button>
    </section>)}
    <button type="button" onClick={close}>{text.close}</button>
  </Dialog>;
}

function membersChecked(form: HTMLFormElement | null): boolean {
  const field = form?.elements.namedItem("members");
  return field instanceof HTMLInputElement && field.checked;
}

function Names({ label, items }: { label: string; items: readonly string[] }) {
  return <li>{label}: {items.length ? items.join(", ") : text.none}</li>;
}

export function SigninSection({ node, session, transport, openJob }: {
  node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void;
}) {
  const [snapshot, setSnapshot] = useState<SigninSnapshot | undefined | null>(null);
  const [pending, setPending] = useState<Pending>();
  const [required, setRequired] = useState(false);
  const [message, setMessage] = useState("");
  const [problem, setProblem] = useState("");
  const [busy, setBusy] = useState(false);
  const [once, setOnce] = useState<Record<string, string>>();
  const [target, setTarget] = useState<SigninMode>("optional");
  const [acknowledged, setAcknowledged] = useState(false);

  const catalogue = transport.catalogue(node.id);
  const find = (id: string) => catalogue.find(entry => entry.id === id);

  async function refresh() { setSnapshot(await loadSignin(transport, node.id)); }

  useEffect(() => {
    let live = true;
    setSnapshot(null);
    loadSignin(transport, node.id)
      .then(next => { if (live) setSnapshot(next); })
      .catch(() => { if (live) setSnapshot(undefined); });
    return () => { live = false; };
  }, [transport, node.id]);

  async function execute(item: Pending, proof?: string) {
    setPending(undefined);
    setRequired(false);
    setBusy(true);
    try {
      const answer = await submit(transport, item.request, proof);
      if (needsStepUp(answer)) {
        if (proof !== undefined) throw new Error(text.failed);
        setRequired(true);
        setPending(item);
        return;
      }
      // A refusal, a greyed (unavailable) answer or ok:false changed nothing: say so as a problem, never as done.
      if (answer.ok === false || answer.greyed === true || answer.refused !== undefined) {
        setMessage("");
        setProblem(answer.summary || text.failed);
        return;
      }
      setMessage(answer.summary);
      setProblem("");
      setAcknowledged(false);
      if (answer.once && Object.keys(answer.once).length > 0) setOnce(answer.once);
      if (answer.job) openJob(answer.job);
      // The change is made: a failed re-read keeps the old figures and the done message.
      await refresh().catch(() => undefined);
    } catch {
      setProblem(text.failed);
    } finally {
      setBusy(false);
    }
  }

  // Every change goes through the confirmation and its second step; nothing is sent from a button directly.
  function dispatch(build: () => Request) {
    try {
      const request = build();
      const action = find(request.action);
      if (action) setPending({ request, action });
    } catch {
      setProblem(text.failed);
    }
  }

  if (snapshot === null) return <p>{text.loading}</p>;
  if (!snapshot) return <p>{text.unreadable}</p>;
  const { status, preview } = snapshot;
  const known = snapshot.links.map(link => link.username);
  const wayBack = isWayBack(status.mode, target);
  const requiredOk = requiredAvailable(preview);
  const unchecked = snapshot.links.filter(link => link.unchecked);
  const shown = status.staged ?? status.active;
  const lastTest = status.lastTest
    ? (status.lastTest.ok ? text.lastTestOk : text.lastTestFailed)(formatEpochUtc(status.lastTest.at, text.never))
    : text.neverTested;

  return <section className="admin-signin" {...askAnchor("accounts", "accounts.enterprise")} aria-label={text.title}>
    <h2>{text.title}</h2>
    {message && <p role="status">{message}</p>}
    {problem && <p role="alert">{problem}</p>}

    <section aria-label={text.statusHeading} {...askAnchor("accounts", "fact.accounts.enterprise-status")}>
      <h3>{text.statusHeading}</h3>
      <p>{text.modeLabel(modeLabel(status.mode))} · {text.revisionLabel(status.revision)}</p>
      <p>{status.active ? text.providerLine(status.active.label, status.active.issuer, status.active.clientId) : text.noProvider}</p>
      <p>{lastTest} {status.staged ? text.stagedYes : text.stagedNo}</p>
      {shown && <p>{shown.secretConfigured ? text.secretConfigured : text.secretMissing}</p>}
    </section>

    <section aria-label={text.providerHeading}>
      <h3>{text.providerHeading}</h3>
      {find("node.sso.set") && <form onSubmit={event => {
        event.preventDefault();
        const data = new FormData(event.currentTarget);
        dispatch(() => stageRequest(node.id, {
          label: String(data.get("label") ?? ""), issuer: String(data.get("issuer") ?? ""),
          clientId: String(data.get("clientId") ?? ""), webOrigin: String(data.get("webOrigin") ?? ""),
        }));
      }}>
        <label>{text.providerLabel} <input {...askAnchor("accounts", "node.sso.set.label")} name="label" type="text" maxLength={512} /></label>
        <label>{text.issuer} <input {...askAnchor("accounts", "node.sso.set.issuer")} name="issuer" type="text" inputMode="url" maxLength={512} /></label>
        <label>{text.clientId} <input {...askAnchor("accounts", "node.sso.set.clientId")} name="clientId" type="text" maxLength={512} /></label>
        <label>{text.webOrigin} <input {...askAnchor("accounts", "node.sso.set.webOrigin")} name="webOrigin" type="text" inputMode="url" maxLength={512} /></label>
        <button type="submit" disabled={busy} {...askAnchor("accounts", "node.sso.set")}>{text.stage}</button>
      </form>}
      {find("node.sso.secret") && <form onSubmit={event => {
        event.preventDefault();
        const form = event.currentTarget;
        const value = String(new FormData(form).get("secret") ?? "");
        dispatch(() => secretRequest(node.id, value));
        form.reset();
      }}>
        <label>{text.secretLabel} <input {...askAnchor("accounts", "node.sso.secret.secret")} name="secret" type="password" autoComplete="off" maxLength={1024} /></label>
        <button type="submit" disabled={busy} {...askAnchor("accounts", "node.sso.secret")}>{text.secretReplace}</button>
        <p>{text.secretNote}</p>
      </form>}
      {shown && shown.callback && <p>{text.callback(shown.callback)}</p>}
      <h4>{text.endpointsHeading}</h4>
      {shown?.endpoints
        ? <>
          <ul>{shown.endpoints.map(endpoint => <li key={endpoint.name}><b>{endpoint.name}</b>: <code>{endpoint.url}</code></li>)}</ul>
          <p>{shown.approved ? text.endpointsApproved : text.endpointsPending}</p>
        </>
        : <p>{text.endpointsNone}</p>}
      <p>
        {find("node.sso.endpoints") && <button type="button" disabled={busy} {...askAnchor("accounts", "node.sso.endpoints")}
          onClick={() => dispatch(() => simpleRequest(node.id, "node.sso.endpoints"))}>{text.discover}</button>}
        {find("node.sso.approve") && <button type="button" disabled={busy} {...askAnchor("accounts", "node.sso.approve")}
          onClick={() => dispatch(() => simpleRequest(node.id, "node.sso.approve"))}>{text.approve}</button>}
        {find("node.sso.test") && <button type="button" disabled={busy} {...askAnchor("accounts", "node.sso.test")}
          onClick={() => dispatch(() => simpleRequest(node.id, "node.sso.test"))}>{text.test}</button>}
      </p>
    </section>

    <section aria-label={text.modeHeading}>
      <h3>{text.modeHeading}</h3>
      <h4>{text.previewHeading}</h4>
      {!preview ? <p>{text.unreadable}</p> : <>
        {requiredOk ? <p>{text.previewReady}</p> : <>
          <p role="status">{text.previewBlocked(preview.blockers.length)}</p>
          <ul>{preview.blockers.map(blocker => <li key={blocker.code}>{blocker.text}</li>)}</ul></>}
        <ul>
          <li>{text.localOnly}: {preview.localOnlyLive.length
            ? preview.localOnlyLive.map(item => `${item.username} (${item.sessions}/${item.keys})`).join(", ") : text.none}</li>
          <Names label={text.emptyPassword} items={preview.emptyPassword} />
          {preview.belowPolicy === null ? <li>{text.belowPolicy}: {text.unknownPolicy}</li>
            : <Names label={text.belowPolicy} items={preview.belowPolicy} />}
          <Names label={text.companyOnly} items={preview.companyOnly} />
          <Names label={text.uncheckedLinks} items={preview.uncheckedLinks} />
          <Names label={text.localAdmins} items={preview.admins} />
          <li>{text.members}: {preview.members.length
            ? preview.members.map(member => `${member.name} ${member.release ?? "?"} ${member.canEnforce ? text.canEnforce : text.cannotEnforce}`).join(", ")
            : text.none}</li>
        </ul></>}
      <p>{text.requiredKeeps}</p>
      {find("node.sso.mode") && <form onSubmit={event => {
        event.preventDefault();
        dispatch(() => modeRequest(node.id, status.mode, target, preview, acknowledged));
      }}>
        <label>{text.modeChoice} <select {...askAnchor("accounts", "node.sso.mode.mode")} value={target}
          onChange={event => { setTarget(event.target.value as SigninMode); setAcknowledged(false); }}>
          {signinModes.map(mode => <option key={mode} value={mode} disabled={mode === "required" && !requiredOk}>{modeLabel(mode)}</option>)}
        </select></label>
        {!requiredOk && <p>{text.requiredBlocked}</p>}
        {wayBack && <label><input {...askAnchor("accounts", "node.sso.mode.acknowledge")} type="checkbox" checked={acknowledged}
          onChange={event => setAcknowledged(event.target.checked)} /> {text.acknowledge}</label>}
        <button type="submit" {...askAnchor("accounts", "node.sso.mode")}
          disabled={busy || target === status.mode || (wayBack && !acknowledged) || (target === "required" && !requiredOk)}>
          {text.switchMode}
        </button>
        {wayBack && !acknowledged && <p>{text.acknowledgeNeeded}</p>}
      </form>}
    </section>

    <section aria-label={text.recheckHeading} {...askAnchor("accounts", "fact.accounts.enterprise-recheck")}>
      <h3>{text.recheckHeading}</h3>
      <p>{text.recheckNote}</p>
      {!snapshot.recheck ? <p>{text.unreadable}</p> : <>
        <p>{text.recheckState(snapshot.recheck.hours, snapshot.recheck.off)}</p>
        <p>{snapshot.recheck.last
          ? text.recheckLast(formatEpochUtc(snapshot.recheck.last.closed, text.never), snapshot.recheck.last.links, snapshot.recheck.last.yes,
            snapshot.recheck.last.no, snapshot.recheck.last.unknown, snapshot.recheck.last.ended, snapshot.recheck.last.held)
          : text.recheckNoRound}
          {snapshot.recheck.open.links > 0 ? ` ${text.recheckOpen(snapshot.recheck.open.done, snapshot.recheck.open.links)}`
            : snapshot.recheck.next ? ` ${text.recheckNext(formatEpochUtc(snapshot.recheck.next))}` : ""}</p>
        <h4>{text.recheckLines}</h4>
        {snapshot.recheck.lines.length === 0 ? <p>{text.recheckNoLines}</p>
          : <ul>{snapshot.recheck.lines.map(line => <li key={`${line.level}:${line.text}`}><strong>{text.recheckLevel(line.level)}</strong> {line.text}</li>)}</ul>}
        {find("node.sso.recheck.interval") && <form onSubmit={event => {
          event.preventDefault();
          const hours = String(new FormData(event.currentTarget).get("hours") ?? "");
          dispatch(() => intervalRequest(node.id, hours));
        }}>
          <label>{text.intervalLabel} <input {...askAnchor("accounts", "node.sso.recheck.interval.hours")} name="hours" type="number" min={1} max={24}
            defaultValue={snapshot.recheck.hours} /></label>
          <button type="submit" disabled={busy} {...askAnchor("accounts", "node.sso.recheck.interval")}>{text.setInterval}</button>
        </form>}
        {find("node.sso.recheck.now") && <form onSubmit={event => {
          event.preventDefault();
          const who = String(new FormData(event.currentTarget).get("name") ?? "");
          dispatch(() => recheckNowRequest(node.id, who, known));
        }}>
          <label>{text.checkPerson} <select {...askAnchor("accounts", "node.sso.recheck.now.name")} name="name" defaultValue="">
            <option value="" />{known.map(name => <option key={name} value={name}>{name}</option>)}</select></label>
          <button type="submit" disabled={busy} {...askAnchor("accounts", "node.sso.recheck.now")}>{text.runNow}</button>
        </form>}
        <h4>{text.holdHeading}</h4>
        {snapshot.recheck.held > 0 ? <>
          <p role="alert">{text.holdLine(snapshot.recheck.held)}</p>
          {find("node.sso.recheck.confirm") && <button type="button" disabled={busy} {...askAnchor("accounts", "node.sso.recheck.confirm")}
            onClick={() => dispatch(() => recheckPlainRequest(node.id, "node.sso.recheck.confirm"))}>{text.holdConfirm}</button>}
          {find("node.sso.recheck.release") && <button type="button" disabled={busy} {...askAnchor("accounts", "node.sso.recheck.release")}
            onClick={() => dispatch(() => recheckPlainRequest(node.id, "node.sso.recheck.release"))}>{text.holdRelease}</button>}
        </> : <p>{text.noHold}</p>}
        {find("node.sso.recheck.on") && <button type="button" disabled={busy || !snapshot.recheck.off} {...askAnchor("accounts", "node.sso.recheck.on")}
          onClick={() => dispatch(() => recheckPlainRequest(node.id, "node.sso.recheck.on"))}>{text.recheckOn}</button>}
        {find("node.sso.recheck.off") && <form onSubmit={event => {
          event.preventDefault();
          const reason = String(new FormData(event.currentTarget).get("reason") ?? "");
          dispatch(() => recheckOffRequest(node.id, reason));
        }}>
          <label>{text.offReason} <input {...askAnchor("accounts", "node.sso.recheck.off.reason")} name="reason" type="text" maxLength={200} /></label>
          <button type="submit" disabled={busy || Boolean(snapshot.recheck.off)} {...askAnchor("accounts", "node.sso.recheck.off")}>{text.recheckOff}</button>
        </form>}
      </>}
      <h4>{text.uncheckedHeading}</h4>
      <p>{text.uncheckedNote}</p>
      <p>{unchecked.length ? unchecked.map(link => link.username).join(", ") : text.none}</p>
    </section>

    <section aria-label={text.linksHeading}>
      <h3>{text.linksHeading}</h3>
      {snapshot.links.length === 0 ? <p>{text.noLinks}</p> : <ul>
        {snapshot.links.map(link => <li key={`${link.username}:${link.issuer}`}>
          {text.linkLine(link.username, link.role, link.subject)} · {link.checked ? text.checkedAt(formatEpochUtc(link.checked)) : text.neverChecked}
          {link.checkResult ? ` · ${text.checkResult(link.checkResult)}` : ""}
          {link.unchecked ? ` · ${text.unchecked}` : ""}{link.suspended ? ` · ${text.suspended}` : ""}{link.review ? ` · ${text.inReview}` : ""}
          {link.review && find("node.sso.approve-link") && <button type="button" disabled={busy}
            {...askRow("accounts", "node.sso.approve-link", link.username)}
            onClick={() => dispatch(() => personRequest(node.id, "node.sso.approve-link", link.username, known))}>{text.approveLink}</button>}
          {find("node.sso.temp-password") && <button type="button" disabled={busy}
            {...askRow("accounts", "node.sso.temp-password", link.username)}
            onClick={() => dispatch(() => personRequest(node.id, "node.sso.temp-password", link.username, known))}>{text.tempPassword}</button>}
        </li>)}
      </ul>}
      <h4>{text.deniedHeading}</h4>
      {snapshot.denied.length === 0 ? <p>{text.noDenied}</p> : <ul>
        {snapshot.denied.map(record => <li key={record.username}>
          {text.deniedLine(record.username, formatEpochUtc(record.since))}
          {find("node.sso.clear-deny") && <button type="button" disabled={busy}
            {...askRow("accounts", "node.sso.clear-deny", record.username)}
            onClick={() => dispatch(() => personRequest(node.id, "node.sso.clear-deny", record.username, snapshot.denied.map(item => item.username)))}>
            {text.clearDeny}</button>}
        </li>)}
      </ul>}
    </section>

    <section aria-label={text.signingHeading} {...askAnchor("accounts", "fact.accounts.enterprise-signing-key")}>
      <h3>{text.signingHeading}</h3>
      <p>{text.signingNote}</p>
      {!snapshot.key ? <p>{text.keyUnreadable}</p> : <>
        <p>{text.keyCurrent(snapshot.key.current.kid, formatEpochUtc(snapshot.key.current.since))}</p>
        {snapshot.key.next && <p>{text.keyNext(snapshot.key.next.kid, formatEpochUtc(snapshot.key.next.signsAt))}</p>}
        {snapshot.key.retiring && <p>{text.keyRetiring(snapshot.key.retiring.kid, formatEpochUtc(snapshot.key.retiring.deletedAt))}</p>}
        <p>{snapshot.key.autoDays ? text.keyAuto(snapshot.key.autoDays) : text.keyAutoOff(snapshot.key.autoOffReason)}</p>
        {(find("node.signing-key.rotate") || find("node.signing-key.rotate-and-retire")) && <form onSubmit={event => event.preventDefault()}>
          <label><input {...askAnchor("accounts", "node.signing-key.rotate.acknowledgeOldMembers")} name="members" type="checkbox" /> {text.acknowledgeMembers}</label>
          {find("node.signing-key.rotate") && <button type="submit" disabled={busy} {...askAnchor("accounts", "node.signing-key.rotate")}
            onClick={event => dispatch(() => rotateRequest(node.id, "node.signing-key.rotate", membersChecked(event.currentTarget.form)))}>{text.rotate}</button>}
          {find("node.signing-key.rotate-and-retire") && <button type="submit" disabled={busy} {...askAnchor("accounts", "node.signing-key.rotate-and-retire")}
            onClick={event => dispatch(() => rotateRequest(node.id, "node.signing-key.rotate-and-retire", membersChecked(event.currentTarget.form)))}>{text.rotateRetire}</button>}
        </form>}
        {find("node.signing-key.auto") && <form onSubmit={event => {
          event.preventDefault();
          const data = new FormData(event.currentTarget);
          dispatch(() => autoRequest(node.id, String(data.get("days") ?? ""), String(data.get("reason") ?? "")));
        }}>
          <label>{text.autoDays} <input {...askAnchor("accounts", "node.signing-key.auto.days")} name="days" type="text" maxLength={3}
            defaultValue={snapshot.key.autoDays ?? "off"} /></label>
          <label>{text.autoReason} <input {...askAnchor("accounts", "node.signing-key.auto.reason")} name="reason" type="text" maxLength={200} /></label>
          <button type="submit" disabled={busy} {...askAnchor("accounts", "node.signing-key.auto")}>{text.setAuto}</button>
        </form>}
      </>}
    </section>

    <section aria-label={text.policyHeading} {...askAnchor("accounts", "fact.accounts.enterprise-password-policy")}>
      <h3>{text.policyHeading}</h3>
      {!snapshot.policy ? <p>{text.policyUnreadable}</p> : <>
        <p>{snapshot.policy.active ? text.policyOn : text.policyOff}</p>
        <ul>
          <Names label={text.policyEmpty} items={snapshot.policy.empty.usernames} />
          <Names label={text.policyBelow} items={snapshot.policy.belowPolicy.usernames} />
          <Names label={text.policyAdmins} items={snapshot.policy.belowPolicyAdmins.usernames} />
        </ul>
        <p>{text.policyUnchecked(snapshot.policy.unchecked)}</p>
      </>}
    </section>

    {pending && <Confirmation action={pending.action} inputs={pending.request.inputs} node={node}
      accounts={session.accounts} stepUp={required}
      close={() => { setPending(undefined); setRequired(false); }}
      confirm={proof => void execute(pending, proof === "" ? undefined : proof)} />}
    {once && <SigninOnceDialog values={once} close={() => setOnce(undefined)} />}
  </section>;
}
