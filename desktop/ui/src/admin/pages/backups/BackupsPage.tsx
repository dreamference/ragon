import { askAnchor } from "../../ask/anchors";
import { isJobActive } from "../jobs/jobs";
import { useCallback, useEffect, useRef, useState } from "react";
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
export function BackupsView({ status }: { status: BackupStatus }) {
  return <section className="admin-backups" aria-label={text.title}>
    <h2>{text.scheduleHeading}</h2>
    <p {...askAnchor("backups", "fact.backups.destination")}>{text.destination}: {status.destination || text.noDestination}</p>
    <p {...askAnchor("backups", "fact.backups.key")}>{status.fingerprint ? text.fingerprint(status.fingerprint) : text.noKey}</p>
    <p>{text.keyNote}</p>
    <p {...askAnchor("backups", "fact.backups.next-run")}>{status.schedule ? `${text.every[status.schedule.every]} · ${status.schedule.at} ${text.scheduleZone}` : text.noNext}
      {status.next && ` · ${text.next(formatUtc(status.next))}`}</p>
    <h3>{text.last}</h3>
    <p {...askAnchor("backups", "fact.backups.last-result")}>{status.last ? `${status.last.ok ? text.lastOk : text.lastFailed}: ${status.last.message} (${formatUtc(status.last.at)})` : text.noLast}</p>
  </section>;
}

/** The short state of one backup: verified, unverified, or one whose key this node lacks. */
export function restoreState(entry: BackupEntry): string {
  return entry.verified ? text.verified : entry.needsPassphrase ? text.needsPassphrase : text.unverified;
}

/** The longest picker label a phone shows in full. */
export const RESTORE_LABEL_MAX = 40;

/**
 * A backup picker label kept short for a phone: its number in the file list, the UTC time (the picker's label says UTC)
 * and the state. The number keeps two backups of the same minute apart; a backup without a time shows its shortened file name.
 */
export function formatRestoreLabel(entry: BackupEntry, index: number): string {
  const head = `#${index + 1} `;
  const tail = ` · ${restoreState(entry)}`;
  if (entry.createdAt) return `${head}${formatUtc(entry.createdAt).replace(/ UTC$/, "")}${tail}`;
  const room = RESTORE_LABEL_MAX - head.length - tail.length;
  const name = entry.file.length <= room ? entry.file : `${entry.file.slice(0, Math.max(room - 1, 1))}…`;
  return `${head}${name}${tail}`;
}

/** Pick list of restorable backups, showing `createdAt` in UTC and verified vs unverified status. */
export function RestoreSelect({ entries }: { entries: readonly BackupEntry[] }) {
  return <select {...askAnchor("backups", "backup.restore.backup")} name="backup" required defaultValue="" aria-label={text.restoreChooseUtc}>
    <option value="">{text.restoreChoose}</option>
    {entries.map((entry, index) => <option key={entry.file} value={entry.file}>
      {formatRestoreLabel(entry, index)}
    </option>)}
  </select>;
}

/** Back up: this node first and primary; the whole fleet a separate, secondary action that names the node count. */
export function BackupNow({ node, count, busy, running, ready, onNode, onAll }: {
  node: string; count: number; busy: boolean; running?: BackupTarget; ready: boolean; onNode(): void; onAll(): void;
}) {
  return <section className="admin-backup-now" aria-label={text.backUpTitle}>
    <h3>{text.backUpTitle}</h3>
    <p className="admin-help">{text.backUpNodeNote(node)}</p>
    <button {...askAnchor("backups", "backup.now")} className="primary" data-admin-control="backup-node" disabled={busy || !ready} onClick={onNode}>
      {running === "node" ? text.running : text.backUpNode}</button>
    {count > 1 && <div className="admin-backup-fleet">
      <h4>{text.fleetTitle}</h4>
      <p className="admin-help">{text.fleetNote(count)}</p>
      <button {...askAnchor("backups", "backup.now.nodes")} type="button" data-admin-control="backup-fleet" disabled={busy || !ready} onClick={onAll}>{running === "fleet" ? text.running : text.backUpAll(count)}</button>
    </div>}
  </section>;
}

/** Restore as its own section: where the backup comes from, which node it replaces and what is lost. */
export function RestoreIntro({ destination, node, entries }: { destination: string; node: string; entries: readonly BackupEntry[] }) {
  return <>
    <h3>{text.restore}</h3>
    <dl>
      <dt>{text.restoreSource}</dt><dd>{destination || text.noDestination}</dd>
      <dt>{text.restoreTarget}</dt><dd>{node}</dd>
    </dl>
    <p>{text.restoreConsequence(node)}</p>
    <p>{text.restorePrimary}</p>
    {entries.length > 0 && <details className="admin-restore-files">
      <summary>{text.restoreFiles(entries.length)}</summary>
      <ol>{entries.map((entry, index) => <li key={entry.file}>{formatRestoreLabel(entry, index)}<br /><code>{entry.file}</code></li>)}</ol>
    </details>}
  </>;
}

/** Which back-up button started the running backup, so only that button says "Backing up…". */
export type BackupTarget = "node" | "fleet";

type Pending = { request: Request; action: Action; target?: BackupTarget };

const JOB_READ_MS = 1000;
/** Failed reads in a row after which the page stops waiting; a restart of the service takes less. */
const JOB_READS_LOST = 30;

/** Waits for the job to end, however long a backup takes, while the page is shown. False when it cannot be read. */
async function jobEnd(transport: AdminTransport, id: string, shown: () => boolean): Promise<boolean> {
  let failed = 0;
  while (transport.readJob && shown()) {
    // One failed read says nothing about the job; many in a row say this page will not learn how it ends.
    const job = await transport.readJob(id).catch(() => undefined);
    if (job === null || (job && !isJobActive(job.state))) return true;
    failed = job ? 0 : failed + 1;
    if (failed === JOB_READS_LOST) return false;
    await new Promise(done => setTimeout(done, JOB_READ_MS));
  }
  return true;
}

export function BackupsPage({ node, session, transport, openJob }: {
  node: NodeInfo; session: Session; transport: AdminTransport; openJob?(id: string): void;
}) {
  const shown = useRef(true);
  useEffect(() => { shown.current = true; return () => { shown.current = false; }; }, []);
  const { check, run: runCheck } = useCheck<{ status: BackupStatus; places: string[]; entries: BackupEntry[] }>("pending");
  const [pending, setPending] = useState<Pending>();
  const [required, setRequired] = useState(false);
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [running, setRunning] = useState<BackupTarget>();
  const [problem, setProblem] = useState("");
  const catalogue = transport.catalogue(node.id);
  const find = (id: string) => catalogue.find(entry => entry.id === id);
  const load = useCallback(() => runCheck(async () => {
    const status = await readStatus(transport, node.id);
    if (!status) throw new Error(text.unreadable);
    if (status.unavailableReason) return { status, places: [], entries: [] };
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
    setProblem("");
    setRunning(item.target);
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
      if (answer.job) {
        // The drawer shows progress, Cancel and a failure; the figures here change when the job ends.
        openJob?.(answer.job);
        if (!await jobEnd(transport, answer.job, () => shown.current)) setMessage(text.jobUnread);
      }
      await load();
    } catch { setMessage(text.failed); }
    finally { setBusy(false); setRunning(undefined); }
  }
  /** Danger and risky actions go through the dialog; the rest run at once. */
  function start(id: string, request: Request, target?: BackupTarget) {
    const action = find(id);
    if (!action) return;
    if (action.risk === "danger" || action.risk === "risky") setPending({ request, action, target });
    else void run({ request, action, target });
  }
  if (!check.value) return checkStatus;
  const { status, places, entries } = check.value;
  if (status.unavailableReason) return <>{checkStatus}<p>{text.linuxRequired}</p></>;
  const form = (id: string) => find(id) !== undefined;
  const files = entries.map(entry => entry.file);
  return <>
    {checkStatus}
    <BackupsView status={status} />
    {message && <p role="status">{message}</p>}
    {problem && <p role="alert">{problem}</p>}
    {form("backup.now") && <BackupNow node={node.name} count={transport.primaryUnknown ? 1 : transport.nodes.length} busy={busy} running={running}
      ready={Boolean(status.destination)}
      onNode={() => start("backup.now", nowRequest(node.id), "node")}
      onAll={() => start("backup.now", nowRequest(transport.primary, []), "fleet")} />}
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
      <label><select {...askAnchor("backups", "backup.set.every")} name="every" aria-label={text.schedule} defaultValue={status.schedule?.every ?? "day"}>
        {everyChoices.map(choice => <option key={choice} value={choice}>{text.every[choice]}</option>)}</select></label>
      <label>{text.at} <input {...askAnchor("backups", "backup.set.at")} name="at" type="time" required defaultValue={status.schedule?.at ?? "02:30"} /></label>
      <button {...askAnchor("backups", "backup.set")} disabled={busy}>{text.setSchedule}</button>
    </form>}
    {form("backup.restore") && <form className="admin-restore" aria-label={text.restore} onSubmit={event => {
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
      <RestoreIntro destination={status.destination} node={node.name} entries={entries} />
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
