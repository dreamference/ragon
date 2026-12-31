import { useEffect, useRef, useState } from "react";
import type { PairingApi, PendingPairing } from "./api";
import { pairingText as text } from "./text";

export function PairingQueue({ requests, full, busy, notice, refresh, approve }: {
  requests: PendingPairing[] | null;
  full?: boolean;
  busy: boolean;
  notice: string;
  refresh(): void;
  approve(id: string): void;
}) {
  if (!requests && !notice && !busy) return null;
  return <section aria-label={text.title}>
    <h2>{text.title}</h2>
    <p role="status">{notice}</p>
    {requests && (requests.length ? <>
        <p>{text.check}</p>
        {full && <p>{text.full}</p>}
        <ul>{requests.map(({ id, nodeId, code }) => <li key={id}>
          {nodeId} · <code>{code}</code>{" "}
          <button type="button" disabled={busy} onClick={() => approve(id)} aria-label={text.approveNode(nodeId)}>
            {text.approve}
          </button>
        </li>)}</ul>
      </> : <p>{text.none}</p>)}
    <button type="button" disabled={busy} onClick={refresh}>{text.refresh}</button>
  </section>;
}

export function PairingPanel({ api, approved }: { api: PairingApi; approved?(): void }) {
  const [requests, setRequests] = useState<PendingPairing[] | null>(null);
  const [full, setFull] = useState(false);
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const operation = useRef(false);

  useEffect(() => {
    let current = true;
    // A primary with pairing off answers no queue (null) and the feature stays hidden.
    void api.pending().then(
      queue => { if (current) { setRequests(queue); setFull(api.overflow?.() === true); } },
      () => { if (current) setNotice(text.unread); },
    );
    return () => { current = false; };
  }, [api]);

  async function run(action: () => Promise<void>, failed: string) {
    if (operation.current) return;
    operation.current = true;
    setBusy(true);
    setNotice("");
    try {
      await action();
    } catch {
      setNotice(failed);
    } finally {
      operation.current = false;
      setBusy(false);
    }
  }

  return <PairingQueue {...{ requests, full, busy, notice }}
    refresh={() => void run(async () => {
      setRequests(await api.pending());
      setFull(api.overflow?.() === true);
    }, text.unread)}
    approve={id => void run(async () => {
      const result = await api.approve(id);
      if (result.status === "unavailable" || result.status === "denied") {
        setRequests(null);
        if (result.status === "denied") setNotice(text.denied);
        return;
      }
      setRequests(queue => queue?.filter(request => request.id !== id) ?? null);
      // Approved, expired or decided elsewhere: the queue has room again.
      setFull(false);
      setNotice(result.status === "approved"
        ? text.approved(result.id)
        : text.stale);
      if (result.status === "approved") approved?.();
    }, text.failed)} />;
}
