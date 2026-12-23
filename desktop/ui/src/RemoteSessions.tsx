import { useCallback, useEffect, useReducer, useRef, useState, type FormEvent } from "react";

import { listenRemoteSession, remoteSessions } from "./bridge";
import { SettingCard, SettingRow, SwitchRow } from "./SettingRow";
import { initialState, reduce } from "./store";
import type { ServerNotification } from "./protocol/ServerNotification";
import type { Thread } from "./protocol/v2/Thread";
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

function ThisComputer() {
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

type Device = { id: string; name: string };

function OtherDevices({ notice, onClose }: { notice: (error: unknown) => void; onClose: () => void }) {
  const [enabled, setEnabled] = useState(false);
  const [devices, setDevices] = useState<Device[] | null>(null);
  const [device, setDevice] = useState<Device | null>(null);
  const [code, setCode] = useState("");
  const [closed, setClosed] = useState("");
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  /** Counts the ended connections: a failed message goes back only into the chat it was written in. */
  const connections = useRef(0);
  const [state, dispatch] = useReducer(
    (current: typeof initialState, action: Parameters<typeof reduce>[1] | { type: "clear" }) =>
      action.type === "clear" ? initialState : reduce(current, action),
    initialState,
  );

  useEffect(() => {
    let mounted = true;
    void remoteSessions.controllerStatus().then((on) => {
      if (mounted) setEnabled(on);
    }).catch(() => {});
    const stop = listenRemoteSession((event) => {
      if ("closed" in event) {
        connections.current += 1;
        setDevice(null);
        dispatch({ type: "clear" });
        setText("");
        setClosed("The remote connection closed.");
      } else {
        dispatch({ type: "notification", notification: event.notification as ServerNotification });
      }
    });
    return () => {
      mounted = false;
      stop();
      void remoteSessions.close().catch(() => {});
    };
  }, []);

  if (!enabled) return null;

  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    try {
      await work();
    } catch (error) {
      notice(error);
    } finally {
      setBusy(false);
    }
  };
  const refresh = async () => setDevices(await remoteSessions.devices());
  const pair = (event: FormEvent) => {
    event.preventDefault();
    void run(async () => {
      await remoteSessions.claim(code);
      setCode((next) => next === code ? "" : next);
      await refresh();
    });
  };
  const open = (id: string) => run(async () => {
    const result = await remoteSessions.open<{ device: Device; threads: Thread[] }>(id);
    setClosed("");
    dispatch({ type: "clear" });
    dispatch({ type: "threads", list: result.threads });
    setDevice(result.device);
  });
  const resume = (thread: string) => run(async () => {
    const result = await remoteSessions.resume<Thread>(thread);
    dispatch({ type: "opened", thread: result });
  });
  const local = () => run(async () => {
    await remoteSessions.close();
    setDevice(null);
    dispatch({ type: "clear" });
    setText("");
    onClose();
  });

  const chat = state.selected ? state.threads[state.selected] : null;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!chat) return;
    // Emptied at once: what is typed while the answer is out is the next message.
    const connection = connections.current;
    setText("");
    void run(async () => {
      try {
        await remoteSessions.send(chat.thread.id, chat.activeTurnId, text);
      } catch (error) {
        if (connection === connections.current) setText((next) => next ? `${text}\n${next}` : text);
        throw error;
      }
    });
  };
  return (
    <SettingCard title="Control other devices">
      {closed && <p role="status">{closed}</p>}
      {device ? (
        <>
          <p>Running on <strong>{device.name}</strong></p>
          <button type="button" disabled={busy} onClick={local}>Return to local chats</button>
          <label>
            Remote chat
            <select disabled={busy} value={state.selected ?? ""} onChange={(event) => void resume(event.target.value)}>
              <option value="" disabled>Choose a chat</option>
              {Object.values(state.threads).map(({ thread }) => (
                <option key={thread.id} value={thread.id}>{thread.name || thread.preview || thread.id}</option>
              ))}
            </select>
          </label>
          {chat && (
            <>
              {chat.turns.map((turn) => (
                <section key={turn.id}>
                  <p>{device.name} · {turn.status}</p>
                  {turn.items.map((item) => {
                    if (item.type === "userMessage") return <p key={item.id}>{item.content.map((part) => part.type === "text" ? part.text : "").join("")}</p>;
                    if (item.type === "agentMessage") return <p key={item.id}>{item.text}</p>;
                    if (item.type === "commandExecution") return <details key={item.id}><summary>Terminal output</summary><pre>{item.aggregatedOutput}</pre></details>;
                    if (!turn.diff && item.type === "fileChange") return (
                      <details key={item.id}><summary>File changes</summary>
                        {item.changes.map((change) => <pre key={change.path}>{change.path}{"\n"}{change.diff}</pre>)}
                      </details>
                    );
                    return null;
                  })}
                  {turn.diff && <details><summary>Turn diff</summary><pre>{turn.diff}</pre></details>}
                </section>
              ))}
              <form onSubmit={submit}>
                <label>Message to {device.name}<textarea value={text} onChange={(event) => setText(event.target.value)} /></label>
                <button disabled={busy || !text.trim()}>{chat.activeTurnId ? "Steer turn" : "Send"}</button>
              </form>
            </>
          )}
        </>
      ) : (
        <>
          <form onSubmit={pair}>
            <label>Pairing code from another computer<input value={code} onChange={(event) => setCode(event.target.value)} autoComplete="off" /></label>
            <button disabled={busy || !code.trim()}>Pair device</button>
          </form>
          <button type="button" disabled={busy} onClick={() => void run(refresh)}>Show paired devices</button>
          {devices?.length === 0 && <p>No paired devices are online.</p>}
          {devices?.map((entry) => (
            <p key={entry.id}><button type="button" disabled={busy} onClick={() => void open(entry.id)}>{entry.name}</button></p>
          ))}
        </>
      )}
    </SettingCard>
  );
}

/** Settings › Connections: this computer as a host, and the other computers it is paired with. */
export function RemoteSessions(props: { notice: (error: unknown) => void; onClose: () => void }) {
  return (
    <>
      <ThisComputer />
      <OtherDevices {...props} />
    </>
  );
}
