import { useEffect, useRef, useState } from "react";
import type { PairingApi, PendingPairing } from "./api";

export function PairingQueue({ requests, busy, notice, refresh, approve }: {
  requests: PendingPairing[] | null;
  busy: boolean;
  notice: string;
  refresh(): void;
  approve(id: string): void;
}) {
  if (!requests && !notice) return null;
  return <section aria-label="Node pairing requests">
    <h2>Node pairing requests</h2>
    <p role="status">{notice}</p>
    {requests && <>
      {requests.length ? <>
        <p>Check that the code matches the one on the secondary before approving.</p>
        <ul>{requests.map(({ id, nodeId, code }) => <li key={id}>
          {nodeId} · <code>{code}</code>{" "}
          <button type="button" disabled={busy} onClick={() => approve(id)} aria-label={`Approve ${nodeId}`}>
            Approve
          </button>
        </li>)}</ul>
      </> : <p>No pending requests.</p>}
      <button type="button" disabled={busy} onClick={refresh}>Refresh requests</button>
    </>}
  </section>;
}

export function PairingPanel({ api }: { api: PairingApi }) {
  const [requests, setRequests] = useState<PendingPairing[] | null>(null);
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const operation = useRef(false);

  useEffect(() => {
    let current = true;
    // Keep the feature hidden until the primary returns a queue, including an empty one.
    void api.pending().then(queue => { if (current) setRequests(queue); }).catch(() => {});
    return () => { current = false; };
  }, [api]);

  async function run(action: () => Promise<void>) {
    if (operation.current) return;
    operation.current = true;
    setBusy(true);
    setNotice("");
    try {
      await action();
    } catch {
      setNotice("The pairing request could not be updated. Refresh requests to check its status.");
    } finally {
      operation.current = false;
      setBusy(false);
    }
  }

  return <PairingQueue {...{ requests, busy, notice }}
    refresh={() => void run(async () => setRequests(await api.pending()))}
    approve={id => void run(async () => {
      const result = await api.approve(id);
      if (result.status === "unavailable" || result.status === "denied") {
        setRequests(null);
        if (result.status === "denied") setNotice("Your admin session could not approve this request.");
        return;
      }
      setRequests(queue => queue?.filter(request => request.id !== id) ?? null);
      setNotice(result.status === "approved"
        ? `Node approved. Audit receipt ${result.id}.`
        : "This request expired or was already approved.");
    })} />;
}
