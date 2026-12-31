import { useEffect, useState } from "react";
import { askAnchor } from "../../ask/anchors";
import { Confirmation, submit } from "../../ActionForm";
import type { AdminTransport, NodeInfo, Session } from "../../transport";
import { storageText as text } from "./english";
import { cleanKinds, cleanRequest, formatBytes, readUsage, usageKinds, warningFor, type CleanKind, type Usage } from "./usage";

/** Presentation only: the same markup the page shows once the answer is in. */
export function StorageView({ usage, node, cleaning, clean }: {
  usage: Usage; node: string; cleaning?: boolean; clean?(kind: CleanKind): void;
}) {
  const warning = warningFor(usage);
  const used = usageKinds.reduce((sum, kind) => sum + usage.kinds[kind], 0);
  const free = formatBytes(usage.freeBytes);
  const system = usage.system && { ...usage.system, warning: warningFor(usage.system) };
  return <section className="admin-storage">
    <h2 {...askAnchor("storage", "storage.usage")}>{text.usageTitle}</h2>
    {warning !== "none" && <p role="alert" data-level={warning}>
      {warning === "low" ? text.warnLow(free, node) : text.warnNear(free, node)}</p>}
    <p>{text.of(free, formatBytes(usage.totalBytes))}</p>
    {system && <>
      {system.warning !== "none" && <p role="alert" data-level={system.warning}>
        {(system.warning === "low" ? text.warnLow : text.warnNear)(formatBytes(system.freeBytes), `${node} (/)`)}</p>}
      <p><code dir="ltr">/</code>: {text.of(formatBytes(system.freeBytes), formatBytes(system.totalBytes))}</p>
    </>}
    <table><tbody>
      {usageKinds.map(kind => <tr key={kind}><th scope="row">{text.kinds[kind]}</th>
        <td>{formatBytes(usage.kinds[kind])}</td></tr>)}
      <tr><th scope="row">{text.total}</th><td>{formatBytes(used)}</td></tr>
    </tbody></table>
    <p>{text.kept}</p>
    <h2 {...askAnchor("storage", "storage.clean")}>{text.cleanTitle}</h2>
    {cleanKinds.map(kind => <button key={kind} disabled={cleaning || !clean} onClick={() => clean?.(kind)}>
      {text.cleanLabels[kind]}</button>)}
  </section>;
}

const unfinished = ["queued", "running", "cancelling"];
const JOB_READS = 600;
const JOB_READ_MS = 500;

/** Waits for a clean-up job and answers what it reports; a job that did not finish well throws. */
export async function ended(transport: AdminTransport, id: string, started: string): Promise<string> {
  if (!transport.readJob) return started;
  for (let read = 0; read < JOB_READS; read += 1) {
    const job = await transport.readJob(id);
    if (job && !unfinished.includes(job.state)) {
      if (job.state !== "done") throw new Error(text.cleanFailed);
      return job.summary ?? "";
    }
    await new Promise(resolve => setTimeout(resolve, JOB_READ_MS));
  }
  return started;
}

type Props = { node: NodeInfo; session: Session; transport: AdminTransport };

/** One page per node: a clean-up answer, an open dialog or a busy flag never carries over to the next node. */
export function StoragePage(props: Props) {
  return <NodeStorage key={props.node.id} {...props} />;
}

function NodeStorage({ node, session, transport }: Props) {
  const [usage, setUsage] = useState<Usage | undefined | null>(null);
  const [pending, setPending] = useState<CleanKind>();
  const [summary, setSummary] = useState("");
  const [busy, setBusy] = useState(false);
  const [required, setRequired] = useState(false);
  const action = transport.catalogue(node.id).find(entry => entry.id === "storage.clean");
  useEffect(() => {
    let live = true;
    setUsage(null);
    readUsage(transport, node.id).then(value => { if (live) setUsage(value); }, () => { if (live) setUsage(undefined); });
    return () => { live = false; };
  }, [transport, node.id]);
  async function run(kind: CleanKind, proof?: string) {
    setPending(undefined);
    setRequired(false);
    setBusy(true);
    try {
      const answer = await submit(transport, cleanRequest(node.id, kind), proof);
      if ("stepUp" in answer) {
        // Nothing ran: ask for the password in the same dialog; a refusal after a proof is a failure.
        if (proof !== undefined) throw new Error(text.cleanFailed);
        setRequired(true);
        setPending(kind);
        return;
      }
      // The node cleans in a job: the new figures exist only once it has ended.
      setSummary(answer.job ? await ended(transport, answer.job, answer.summary) : answer.summary);
      // The clean-up already ran: a failed re-read keeps the old figures and the success message.
      await readUsage(transport, node.id).then(next => { if (next) setUsage(next); }, () => undefined);
    } catch { setSummary(text.cleanFailed); }
    finally { setBusy(false); }
  }
  if (usage === null) return <p>{text.loading}</p>;
  if (!usage) return <p>{text.unreadable}</p>;
  return <>
    <StorageView usage={usage} node={node.name} cleaning={busy} clean={action ? setPending : undefined} />
    {!action && <p>{text.unavailable}</p>}
    {summary && <p role="status">{summary}</p>}
    {action && pending && <Confirmation action={action} node={node} accounts={session.accounts} stepUp={required}
      inputs={{ node: node.id, kind: pending }} close={() => { setPending(undefined); setRequired(false); }}
      confirm={proof => void run(pending, proof === "" ? undefined : proof)} />}
  </>;
}
