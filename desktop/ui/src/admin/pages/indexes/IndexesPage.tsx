import { useEffect, useRef, useState } from "react";
import type { AdminTransport, NodeInfo } from "../../transport";
import { maxMemoryMb, minMemoryMb, readIndexes, runIndexChange, type IndexChange, type IndexStatus } from "./indexes";

const text = {
  title: "Indexes", loading: "Loading indexes…", failed: "Could not read the indexes.",
  changeFailed: "Could not change indexing.", empty: "Nothing is indexed.",
  paused: "Indexing paused", active: "Indexing active", pause: "Pause indexing", resume: "Resume indexing",
  memory: "Memory budget (MB)", save: "Save budget", reindex: "Re-index now", started: "Re-indexing job started.",
  indexed: "Indexed source", size: "Size",
};

export function IndexesView({ status, busy, change }: {
  status: IndexStatus; busy: boolean; change(value: IndexChange | number): void;
}) {
  const bytes = new Intl.NumberFormat(undefined, { style: "unit", unit: "byte" });
  return <>
    <p>{status.paused ? text.paused : text.active}</p>
    {status.indexes.length ? <table>
      <thead><tr><th scope="col">{text.indexed}</th><th scope="col">{text.size}</th></tr></thead>
      <tbody>{status.indexes.map(({ name, sizeBytes }, index) => <tr key={index}>
        <th scope="row">{name}</th><td>{bytes.format(sizeBytes)}</td>
      </tr>)}</tbody>
    </table> : <p>{text.empty}</p>}
    <form onSubmit={event => {
      event.preventDefault();
      change(Number(new FormData(event.currentTarget).get("memory")));
    }}>
      <label>{text.memory} <input key={status.memoryMb} name="memory" type="number" defaultValue={status.memoryMb}
        min={minMemoryMb} max={maxMemoryMb} step={1} required disabled={busy} /></label>
      <button disabled={busy}>{text.save}</button>
    </form>
    <button disabled={busy} onClick={() => change(status.paused ? "index.resume" : "index.pause")}>
      {status.paused ? text.resume : text.pause}
    </button>
    <button disabled={busy} onClick={() => change("index")}>{text.reindex}</button>
  </>;
}

type Props = { node: NodeInfo; transport: AdminTransport; openJob(id: string): void };

export function IndexesPage(props: Props) {
  return <NodeIndexes key={props.node.id} {...props} />;
}

function NodeIndexes({ node, transport, openJob }: Props) {
  const [status, setStatus] = useState<IndexStatus | null>();
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const active = useRef<AbortController | null>(null);
  useEffect(() => {
    const controller = new AbortController();
    active.current = controller;
    setStatus(undefined);
    setBusy(false);
    setMessage("");
    void readIndexes(transport, node.id).then(
      value => { if (!controller.signal.aborted) setStatus(value); },
      () => { if (!controller.signal.aborted) setStatus(null); },
    );
    return () => controller.abort();
  }, [node.id, transport]);

  async function change(value: IndexChange | number) {
    const signal = active.current?.signal;
    if (!signal || signal.aborted || busy) return;
    setBusy(true);
    setMessage("");
    try {
      const result = await runIndexChange(transport, node.id, value);
      if (signal.aborted) return;
      if (result.job) {
        openJob(result.job);
        setMessage(text.started);
      } else {
        const updated = await readIndexes(transport, node.id);
        if (!signal.aborted) setStatus(updated);
      }
    } catch {
      if (!signal.aborted) setMessage(text.changeFailed);
    } finally {
      if (!signal.aborted) setBusy(false);
    }
  }

  return <section aria-label={text.title}>
    {status === undefined ? <p role="status">{text.loading}</p>
      : status === null ? <p role="alert">{text.failed}</p>
      : <IndexesView status={status} busy={busy} change={value => void change(value)} />}
    {message && <p role="status">{message}</p>}
  </section>;
}
