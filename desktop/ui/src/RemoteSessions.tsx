import { useCallback, useEffect, useState } from "react";

import { remoteSessions } from "./bridge";
import { SettingCard, SettingRow, SwitchRow } from "./SettingRow";
import type { RemoteControlClient } from "./protocol/v2/RemoteControlClient";
import type { RemoteControlStatusReadResponse } from "./protocol/v2/RemoteControlStatusReadResponse";

const statusLabel = { disabled: "Disabled", connecting: "Connecting…", connected: "Connected", errored: "Connection failed" };

async function pairedDevices(environmentId: string): Promise<RemoteControlClient[]> {
  const first = await remoteSessions.clients(environmentId, null);
  const clients = first.data;
  let cursor = first.nextCursor;
  while (cursor !== null) {
    const page = await remoteSessions.clients(environmentId, cursor);
    clients.push(...page.data);
    cursor = page.nextCursor;
  }
  return clients;
}

export function RemoteSessions() {
  const [status, setStatus] = useState<RemoteControlStatusReadResponse | null>(null);
  const [clients, setClients] = useState<RemoteControlClient[]>([]);
  const [pairing, setPairing] = useState<{ code: string; expiresAt: number } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const refresh = useCallback(async () => {
    const next = await remoteSessions.status();
    setStatus(next);
    if (next?.status !== "disabled" && next?.environmentId) {
      setClients(await pairedDevices(next.environmentId));
    } else {
      setClients([]);
    }
  }, []);

  useEffect(() => {
    refresh().catch((reason: unknown) => setError(String(reason)));
  }, [refresh]);

  useEffect(() => {
    if (busy || (status?.status !== "connecting" && !pairing)) return;
    const timer = window.setTimeout(async () => {
      try {
        if (pairing && (Date.now() >= pairing.expiresAt || (await remoteSessions.pairStatus(pairing.code)).claimed)) {
          setPairing(null);
        }
        await refresh();
      } catch (reason) {
        setPairing(null);
        setError(String(reason));
      }
    }, 1500);
    return () => window.clearTimeout(timer);
  }, [busy, status, pairing, refresh]);

  async function run(action: () => Promise<void>) {
    setBusy(true);
    setError("");
    try {
      await action();
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  if (!status && !error) return null;
  const connected = status?.status === "connected";
  const environmentId = status?.environmentId;
  return (
    <SettingCard title="Control this computer">
      {status ? <SwitchRow title="Allow remote control" checked={status.status !== "disabled"} disabled={busy}
        note={<span role="status">{statusLabel[status.status]}</span>}
        onChange={(on) => void run(async () => {
          setStatus(await remoteSessions.access(on));
          setPairing(null);
          await refresh();
        })} /> : null}
      {connected ? <SettingRow title="Pair a device" note="Enter the code on a device signed in to your Ragon account.">
        <button type="button" disabled={busy} onClick={() => void run(async () => {
          const pair = await remoteSessions.pair();
          if (!pair.manualPairingCode) throw new Error("The relay did not return a pairing code.");
          setPairing({ code: pair.manualPairingCode, expiresAt: Number(pair.expiresAt) * 1000 });
        })}>Get pairing code</button>
      </SettingRow> : null}
      {pairing ? <SettingRow title="Pairing code"><code>{pairing.code}</code></SettingRow> : null}
      {environmentId && status?.status !== "disabled" ? (
        <SettingRow title="Paired devices" stacked>
          <button type="button" disabled={busy} onClick={() => void run(refresh)}>Refresh devices</button>
          {clients.length === 0 ? <p>No paired devices.</p> : (
            <ul aria-label="Paired devices">
              {clients.map((client) => {
                const label = client.displayName || client.deviceModel || client.platform || client.clientId;
                return <li key={client.clientId}>
                  <span>{label}</span>{" "}
                  <button type="button" aria-label={`Revoke ${label}`} disabled={busy} onClick={() => void run(async () => {
                    await remoteSessions.revoke(environmentId, client.clientId);
                    await refresh();
                  })}>Revoke</button>
                </li>;
              })}
            </ul>
          )}
        </SettingRow>
      ) : null}
      {error ? <p role="alert">{error}</p> : null}
    </SettingCard>
  );
}
