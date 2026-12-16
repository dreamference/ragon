import { askAnchor } from "../../ask/anchors";
import { useCallback, useEffect, useState } from "react";
import { CheckStatus, useCheck } from "../../CheckStatus";
import { Confirmation, submit } from "../../ActionForm";
import type { Action, AdminTransport, NodeInfo, Request, Session } from "../../transport";
import { backupsText as text } from "./english";
import {
  backupNeedsPassphrase,
  destinationRequest,
  destinationsRequest,
  everyChoices,
  formatUtc,
  nowRequest,
  parseNames,
  passphraseProblem,
  readStatus,
  resolvePickerEntries,
  restoreRequest,
  scheduleRequest,
  type BackupEntry,
  type BackupStatus,
} from "./backups";

/** Presentation only: the state of the backups as the page shows it. */
export function BackupsView({ status, node }: { status: BackupStatus; node: string }) {
  return <section className="admin-backups" aria-label={text.title}>
    <h2>{text.title} · {node}</h2>
    <p {...askAnchor("backups", "fact.backups.destination")}>{text.destination}: {status.destination || text.noDestination}</p>
    <p {...askAnchor("backups", "fact.backups.key")}>{status.fingerprint ? text.fingerprint(status.fingerprint) : text.noKey}</p>
    <p>{text.keyNote}</p>
    <p {...askAnchor("backups", "fact.backups.next-run")}>{status.schedule ? `${text.every[status.schedule.every]} · ${status.schedule.at} ${text.scheduleZone}` : text.noNext}
      {status.next && ` · ${text.next(formatUtc(status.next))}`}</p>
    <h3>{text.last}</h3>
    <p {...askAnchor("backups", "fact.backups.last-result")}>{status.last ? `${status.last.ok ? text.lastOk : text.lastFailed}: ${status.last.message} (${formatUtc(status.last.at)})` : text.noLast}</p>
  </section>;
}

/** Formats a backup picker label, distinguishing authenticated (`verified`) from unverified header timestamps. */
export function formatRestoreLabel(entry: BackupEntry): string {
  if (!entry.createdAt) {
    return `${entry.file} (${entry.verified ? text.verified : text.unverified})`;
  }
  const when = formatUtc(entry.createdAt);
  if (entry.verified) {
    return `${when} · ${entry.file} (${text.verified})`;
  }
  const state = entry.needsPassphrase ? `${text.unverified}; ${text.passphraseRequired}` : text.unverified;
  return `${when} (${state}) · ${entry.file}`;
}

/** Pick list of restorable backups, showing `createdAt` in UTC and verified vs unverified status. */
export function RestoreSelect({ entries }: { entries: readonly BackupEntry[] }) {
  return <select {...askAnchor("backups", "backup.restore.backup")} name="backup" required defaultValue="">
    <option value="">{text.restoreChoose}</option>
    {entries.map(entry => <option key={entry.file} value={entry.file}>
      {formatRestoreLabel(entry)}
    </option>)}
  </select>;
}

type Pending = { request: Request; action: Action };

export function BackupsPage({ node, session, transport }: { node: NodeInfo; session: Session; transport: AdminTransport }) {
  const { check, run: runCheck } = useCheck<{ status: BackupStatus; places: string[]; entries: BackupEntry[] }>("pending");
  const [pending, setPending] = useState<Pending>();
  const [required, setRequired] = useState(false);
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const catalogue = transport.catalogue(node.id);
  const find = (id: string) => catalogue.find(entry => entry.id === id);
  const load = useCallback(() => runCheck(async () => {
    const status = await readStatus(transport, node.id);
    if (!status) throw new Error(text.unreadable);
    const places = transport.fetchPicks
      ? await transport.fetchPicks(node.id, "backup.destinations")
      : parseNames(await transport.run(destinationsRequest(node.id)));
    if (!places) throw new Error(text.unreadable);
    return { status, places, entries: resolvePickerEntries(status, transport.picks(node.id, "backup.list")) };
  }), [runCheck, transport, node.id]);
  useEffect(() => { void load(); }, [load]);
  const checkStatus = <CheckStatus id="backups" check={check} retry={load} failure={text.unreadable} pending={text.loading} stale />;

  async function run(item: Pending, proof?: string) {
    setPending(undefined);
    setRequired(false);
    setBusy(true);
    try {
      const answer = await submit(transport, item.request, proof);
      if ("stepUp" in answer) {
        // Nothing ran: ask for the password in the same dialog; a refusal after a proof is a failure.
        if (proof !== undefined) throw new Error(text.failed);
        setRequired(true);
        setPending(item);
        return;
      }
      setMessage(answer.summary);
      await load();
    } catch { setMessage(text.failed); }
    finally { setBusy(false); }
  }
  /** Danger and risky actions go through the dialog; the rest run at once. */
  function start(id: string, request: Request) {
    const action = find(id);
    if (!action) return;
    if (action.risk === "danger" || action.risk === "risky") setPending({ request, action });
    else void run({ request, action });
  }
  if (!check.value) return checkStatus;
  const { status, places, entries } = check.value;
  const form = (id: string) => find(id) !== undefined;
  const files = entries.map(entry => entry.file);
  return <>
    {checkStatus}
    <BackupsView status={status} node={node.name} />
    {message && <p role="status">{message}</p>}
    {problem && <p role="alert">{problem}</p>}
    {form("backup.destination") && <form onSubmit={event => {
      event.preventDefault();
      const data = new FormData(event.currentTarget);
      const [first, again] = [String(data.get("first") ?? ""), String(data.get("again") ?? "")];
      const bad = passphraseProblem(first, again);
      if (bad) { setProblem(bad === "short" ? text.short : text.mismatch); return; }
      setProblem("");
      try { start("backup.destination", destinationRequest(node.id, String(data.get("destination") ?? ""), places, first, again)); }
      catch { setProblem(text.failed); }
    }}>
      <label>{text.destination} <select {...askAnchor("backups", "backup.destination.destination")} name="destination" required defaultValue="">
        <option value="">{text.choose}</option>{places.map(name => <option key={name}>{name}</option>)}</select></label>
      <label>{text.passphrase} <input {...askAnchor("backups", "backup.destination.passphrase")} name="first" type="password" autoComplete="off" required /></label>
      <label>{text.again} <input data-ask-part="backup.destination.passphrase" name="again" type="password" autoComplete="off" required /></label>
      <button {...askAnchor("backups", "backup.destination")} disabled={busy}>{text.setDestination}</button>
    </form>}
    {form("backup.set") && <form onSubmit={event => {
      event.preventDefault();
      const data = new FormData(event.currentTarget);
      try { start("backup.set", scheduleRequest(node.id, String(data.get("every") ?? ""), String(data.get("at") ?? ""))); }
      catch { setProblem(text.failed); }
    }}>
      <h3>{text.schedule}</h3>
      <label><select {...askAnchor("backups", "backup.set.every")} name="every" defaultValue={status.schedule?.every ?? "day"}>
        {everyChoices.map(choice => <option key={choice} value={choice}>{text.every[choice]}</option>)}</select></label>
      <label>{text.at} <input {...askAnchor("backups", "backup.set.at")} name="at" type="time" required defaultValue={status.schedule?.at ?? "02:30"} /></label>
      <button {...askAnchor("backups", "backup.set")} disabled={busy}>{text.setSchedule}</button>
    </form>}
    {form("backup.now") && <>
      <button className="primary" {...askAnchor("backups", "backup.now")} disabled={busy || !status.destination} onClick={() => start("backup.now", nowRequest(node.id))}>
        {busy ? text.running : text.backUpNow}</button>
      {transport.nodes.length > 1 && <button {...askAnchor("backups", "backup.now.nodes")} disabled={busy || !status.destination}
        onClick={() => start("backup.now", nowRequest(transport.primary, []))}>{text.backUpAll}</button>}
    </>}
    {form("backup.restore") && <form onSubmit={event => {
      event.preventDefault();
      const data = new FormData(event.currentTarget);
      const chosen = String(data.get("backup") ?? "");
      const selected = entries.find(entry => entry.file === chosen);
      const passphrase = String(data.get("passphrase") ?? "") || undefined;
      if (backupNeedsPassphrase(selected, status.fingerprint) && !passphrase) {
        setProblem(text.passphraseNeeded);
        return;
      }
      setProblem("");
      try { start("backup.restore", restoreRequest(node.id, chosen, files, passphrase)); }
      catch { setProblem(text.failed); }
    }}>
      <h3>{text.restore}</h3>
      {entries.length === 0 ? <p>{text.restoreNone}</p> : <>
        {entries.some(entry => !entry.verified) && <p>{text.unverifiedNote}</p>}
        <label><RestoreSelect entries={entries} /></label>
        <label>{text.restorePassphrase} <input {...askAnchor("backups", "backup.restore.passphrase")} name="passphrase" type="password" autoComplete="off" /></label>
        <button className="danger-button" {...askAnchor("backups", "backup.restore")} disabled={busy}>{text.restoreButton}</button></>}
    </form>}
    {pending && <Confirmation action={pending.action} node={node} accounts={session.accounts} stepUp={required}
      inputs={pending.request.inputs} close={() => { setPending(undefined); setRequired(false); }}
      confirm={proof => void run(pending, proof === "" ? undefined : proof)} />}
  </>;
}
