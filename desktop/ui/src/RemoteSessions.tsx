import { useEffect, useReducer, useState, type FormEvent } from "react";
import { listenRemoteSession, remoteSession } from "./bridge";
import { SettingCard } from "./SettingRow";
import { initialState, reduce } from "./store";
import type { ServerNotification } from "./protocol/ServerNotification";
import type { Thread } from "./protocol/v2/Thread";

type Device = { id: string; name: string };

export function RemoteSessions({ notice, onClose }: { notice: (error: unknown) => void; onClose: () => void }) {
  const [enabled, setEnabled] = useState(false);
  const [devices, setDevices] = useState<Device[] | null>(null);
  const [device, setDevice] = useState<Device | null>(null);
  const [code, setCode] = useState("");
  const [pairingCode, setPairingCode] = useState("");
  const [hostStatus, setHostStatus] = useState("");
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [state, dispatch] = useReducer(
    (current: typeof initialState, action: Parameters<typeof reduce>[1] | { type: "clear" }) =>
      action.type === "clear" ? initialState : reduce(current, action),
    initialState,
  );

  useEffect(() => {
    let mounted = true;
    void remoteSession<boolean>({ type: "remote-session/status" }).then((on) => {
      if (mounted) setEnabled(on);
    }).catch(() => {});
    const stop = listenRemoteSession((event) => {
      if ("closed" in event) {
        setDevice(null);
        dispatch({ type: "clear" });
        setText("");
        setHostStatus("The remote connection closed.");
      } else {
        dispatch({ type: "notification", notification: event.notification as ServerNotification });
      }
    });
    return () => {
      mounted = false;
      stop();
      void remoteSession({ type: "remote-session/close" }).catch(() => {});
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
  const refresh = async () => setDevices(await remoteSession<Device[]>({ type: "remote-session/devices" }));
  const pair = (event: FormEvent) => {
    event.preventDefault();
    void run(async () => {
      await remoteSession({ type: "remote-session/pair", code });
      setCode("");
      await refresh();
    });
  };
  const host = (action: "enable" | "disable" | "code") => run(async () => {
    const result = await remoteSession<string | null>({ type: "remote-session/host", action });
    if (action === "code") {
      setPairingCode(result ?? "");
      setHostStatus(result ? "" : "Wait for the relay to connect and try again.");
    } else {
      setPairingCode("");
      setHostStatus(action === "disable" ? "Control is disabled on this computer." : "Control status: " + result);
    }
  });
  const open = (id: string) => run(async () => {
    const result = await remoteSession<{ device: Device; threads: Thread[] }>({ type: "remote-session/open", device: id });
    dispatch({ type: "clear" });
    dispatch({ type: "threads", list: result.threads });
    setDevice(result.device);
  });
  const resume = (thread: string) => run(async () => {
    const result = await remoteSession<Thread>({ type: "remote-session/resume", thread });
    dispatch({ type: "opened", thread: result });
  });
  const local = () => run(async () => {
    await remoteSession({ type: "remote-session/close" });
    setDevice(null);
    dispatch({ type: "clear" });
    setText("");
    onClose();
  });

  const chat = state.selected ? state.threads[state.selected] : null;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!chat) return;
    void run(async () => {
      await remoteSession({ type: "remote-session/send", thread: chat.thread.id, turn: chat.activeTurnId, text });
      setText("");
    });
  };
  return (
    <SettingCard title="Control other devices">
      {hostStatus && <p role="status">{hostStatus}</p>}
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
          <button type="button" disabled={busy} onClick={() => void host("enable")}>Allow control of this computer</button>
          <button type="button" disabled={busy} onClick={() => void host("code")}>Get a pairing code</button>
          <button type="button" disabled={busy} onClick={() => void host("disable")}>Stop allowing control</button>
          {pairingCode && <p>Pairing code <strong>{pairingCode}</strong></p>}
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
