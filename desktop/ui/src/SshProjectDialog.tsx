import { useEffect, useMemo, useRef, useState } from "react";
import { approvalScope, changeLines, mayAnswer, plainLine } from "./approval-scope";
import { sshProject } from "./bridge";
import { changeOperation } from "./diff";
import { ScopeLines, ScopeUnshown } from "./ScopeLines";
import { RpcClient } from "./rpc";
import type { FileUpdateChange } from "./protocol/v2/FileUpdateChange";
import type { Thread } from "./protocol/v2/Thread";
import type { ThreadItem } from "./protocol/v2/ThreadItem";
import type { ServerRequest } from "./protocol/ServerRequest";

type Approval = Extract<ServerRequest, { method: "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" }>;

function history(thread: Thread): Array<{ label: string; text: string }> {
  return thread.turns.flatMap((turn) => turn.items.flatMap((item) => {
    if (item.type === "agentMessage") return [{ label: "Ragon", text: item.text }];
    if (item.type === "userMessage") return [{ label: "You", text: item.content.map((entry) => entry.type === "text" ? entry.text : "").join("\n") }];
    return [];
  }));
}

const KINDS = { add: "Create", delete: "Delete", update: "Change", unknown: "Unknown change to" } as const;

/** One line for each thing a file-change approval allows; empty when the host named nothing. */
function changeScope(grantRoot: string | null | undefined, changes: FileUpdateChange[]): string[] {
  return [
    ...(grantRoot ? [`Write anywhere under ${plainLine(grantRoot)} until this chat ends`] : []),
    ...changes.map((change) => {
      const { path, kind } = change;
      return kind?.type === "update" && kind.move_path ? `Move ${plainLine(path)} to ${plainLine(kind.move_path)}` : `${KINDS[changeOperation(change)]} ${plainLine(path)}`;
    }),
  ];
}

export function SshProjectDialog({ onClose }: { onClose(): void }) {
  const client = useMemo(() => new RpcClient(sshProject.transport), []);
  const [host, setHost] = useState("");
  const [folder, setFolder] = useState("");
  const [cwd, setCwd] = useState<string | null>(null);
  const [threads, setThreads] = useState<Thread[]>([]);
  const [cursor, setCursor] = useState<string | null>(null);
  const [transcript, setTranscript] = useState<Array<{ label: string; text: string }>>([]);
  const [draft, setDraft] = useState("");
  const [turnPending, setTurnPending] = useState(false);
  const [turnId, setTurnId] = useState<string | null>(null);
  const [thread, setThread] = useState<Thread | null>(null);
  const [approvals, setApprovals] = useState<Approval[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [changes, setChanges] = useState<Record<string, FileUpdateChange[]>>({});
  const streamed = useRef("");
  const lifecycle = useRef(0);

  const reset = () => {
    lifecycle.current += 1;
    setCwd(null);
    setThread(null);
    setThreads([]);
    setCursor(null);
    setTurnPending(false);
    setTurnId(null);
    setApprovals([]);
    setChanges({});
    setTranscript([]);
    setDraft("");
    setBusy(false);
    streamed.current = "";
  };
  /** The files of a change, kept until the chat closes: its approval names the item alone. */
  const recordChanges = (items: ThreadItem[]) => {
    const found = items.flatMap((item) => item.type === "fileChange" ? [[item.id, item.changes] as const] : []);
    if (found.length) setChanges((known) => ({ ...known, ...Object.fromEntries(found) }));
  };
  const failed = (reason: unknown) => setError(reason instanceof Error ? reason.message : String(reason));
  const disconnect = () => {
    client.fail("The SSH project disconnected.");
    reset();
    void sshProject.close().catch(failed);
  };

  useEffect(() => {
    const stop = sshProject.listen((message) => client.receive(message), (reason) => {
      client.fail(reason);
      reset();
      failed(reason);
    });
    return () => {
      lifecycle.current += 1;
      stop();
      client.fail("The SSH project window closed.");
      void sshProject.close().catch(() => {});
    };
  }, [client]);

  client.onNotification = (notice) => {
    if (notice.method === "item/started") recordChanges([notice.params.item]);
    if (notice.method === "item/fileChange/patchUpdated") {
      const { itemId, changes: updated } = notice.params;
      setChanges((known) => ({ ...known, [itemId]: updated }));
    }
    if (notice.method === "turn/started") {
      streamed.current = "";
      setTurnId(notice.params.turn.id);
      setTurnPending(true);
    } else if (notice.method === "item/agentMessage/delta") {
      streamed.current += notice.params.delta;
    } else if (notice.method === "item/completed" && notice.params.item.type === "agentMessage") {
      const text = notice.params.item.text;
      setTranscript((entries) => [...entries, { label: "Ragon", text }]);
      streamed.current = "";
    } else if (notice.method === "turn/completed") {
      const text = streamed.current;
      if (text) setTranscript((entries) => [...entries, { label: "Ragon", text }]);
      streamed.current = "";
      setTurnId(null);
      setTurnPending(false);
      if (notice.params.turn.error) failed(notice.params.turn.error.message);
    } else if (notice.method === "serverRequest/resolved") {
      setApprovals((pending) => pending.filter((entry) => entry.id !== notice.params.requestId));
    }
  };
  client.onServerRequest = (request) => {
    if (request.method === "item/commandExecution/requestApproval" || request.method === "item/fileChange/requestApproval") {
      setApprovals((pending) => [...pending.filter((entry) => entry.id !== request.id), request]);
    }
  };

  const run = async (action: (active: () => boolean) => Promise<void>) => {
    const generation = lifecycle.current;
    const active = () => lifecycle.current === generation;
    setBusy(true);
    setError("");
    try {
      await action(active);
    } catch (reason) {
      if (active()) failed(reason);
    } finally {
      if (active()) setBusy(false);
    }
  };

  const list = async (active: () => boolean, page: string | null = null) => {
    const result = await client.request("thread/list", { cursor: page });
    if (!active()) return;
    setThreads((previous) => page ? [...previous, ...result.data] : result.data);
    setCursor(result.nextCursor);
  };
  const connect = () => run(async (active) => {
    try {
      const selected = await sshProject.open(host.trim(), folder);
      if (!active()) return;
      await client.request("initialize", { clientInfo: { name: "ragon-desktop-ssh", title: "Ragon Desktop", version: "1" }, capabilities: null });
      await client.initialized();
      await list(active);
      if (active()) setCwd(selected);
    } catch (reason) {
      if (active()) await sshProject.close();
      throw reason;
    }
  });
  const openThread = (threadId?: string) => run(async (active) => {
    const answer = threadId
      ? await client.request("thread/resume", { threadId })
      : await client.request("thread/start", {});
    if (!active()) return;
    recordChanges(answer.thread.turns.flatMap((turn) => turn.items));
    setThread(answer.thread);
    setTranscript(history(answer.thread));
  });
  const submit = () => thread && run(async (active) => {
    const text = draft.trim();
    if (!text) return;
    setTurnPending(true);
    setDraft("");
    setTranscript((entries) => [...entries, { label: "You", text }]);
    try {
      await client.request("turn/start", { threadId: thread.id, input: [{ type: "text", text, text_elements: [] }] });
    } catch (reason) {
      if (active()) {
        setTurnPending(false);
        setDraft(text);
        setTranscript((entries) => entries.slice(0, -1));
      }
      throw reason;
    }
  });

  return (
    <div className="dialog-backdrop">
      <section className="dialog project-dialog" role="dialog" aria-modal="true" aria-label="SSH project">
        <h3>SSH project</h3>
        {cwd === null ? (
          <form onSubmit={(event) => { event.preventDefault(); void connect(); }}>
            <label>SSH host<input autoFocus autoComplete="off" disabled={busy} value={host} onChange={(event) => setHost(event.target.value)} required /></label>
            <label>Remote folder<input placeholder="/path/to/project" disabled={busy} value={folder} onChange={(event) => setFolder(event.target.value)} required /></label>
            <p className="dialog-note">Use a host or SSH alias whose host key you already trust.</p>
            <div className="dialog-actions">
              <button type="submit" className="primary" disabled={busy}>{busy ? "Connecting…" : "Connect"}</button>
              <button type="button" onClick={onClose}>Close</button>
            </div>
          </form>
        ) : (
          <>
            <p><strong>{host}</strong> · <code>{cwd}</code></p>
            {thread === null ? (
              <>
                <button className="primary" disabled={busy} onClick={() => void openThread()}>New chat</button>
                {threads.length ? <h4>Resume a chat</h4> : null}
                <ul>
                  {threads.map((entry) => <li key={entry.id}><button disabled={busy} onClick={() => void openThread(entry.id)}>{entry.name || entry.preview || entry.id}</button></li>)}
                </ul>
                {cursor ? <button disabled={busy} onClick={() => void run((active) => list(active, cursor))}>More chats</button> : null}
              </>
            ) : (
              <>
                <div role="log" aria-label="Conversation">
                  {transcript.map((entry, index) => <p key={index}><strong>{entry.label}</strong><br /><span style={{ whiteSpace: "pre-wrap" }}>{entry.text}</span></p>)}
                </div>
                {approvals.map((approval) => {
                  const file = approval.method === "item/fileChange/requestApproval";
                  const scope = file ? changeScope(approval.params.grantRoot, changes[approval.params.itemId] ?? []) : [];
                  const item = file ? { files: changeLines(changes[approval.params.itemId]) } : {};
                  const asked = approvalScope(approval.method, approval.params, item);
                  // An entry that names no operation is never approved unseen (tracker #3967).
                  const unclear = file && (changes[approval.params.itemId] ?? []).some((change) => changeOperation(change) === "unknown");
                  const may = (decision: "accept" | "decline") => !(unclear && decision === "accept") && mayAnswer(approval.method, approval.params, item, { decision });
                  return (
                    <div key={approval.id} role="group" aria-label="Approval">
                      <strong>{file ? "Apply changes on the SSH host?" : "Run this command on the SSH host?"}</strong>
                      {file ? (
                        <>
                          {asked.reason ? <p>{asked.reason}</p> : null}
                          {scope.length
                            ? <ul>{scope.map((line) => <li key={line}><code>{line}</code></li>)}</ul>
                            : <p>The host did not say which files this changes, so it can only be declined.</p>}
                          {unclear ? <p>The host did not say what it does to every file, so it can only be declined.</p> : null}
                        </>
                      ) : (
                        <>
                          {asked.command ? <pre>{asked.command}</pre> : null}
                          {asked.reason ? <p>{asked.reason}</p> : null}
                          <ScopeLines lines={asked.lines} />
                        </>
                      )}
                      <ScopeUnshown unshown={asked.unshown} where="Answer it in Ragon on the SSH host." />
                      {asked.unshown.length || unclear || may("accept") ? null : <p className="warn">This request cannot be approved from here. Answer it in Ragon on the SSH host.</p>}
                      {(["accept", "decline"] as const).map((decision) => (
                        <button key={decision} disabled={busy || !may(decision)} onClick={() => void run(async (active) => {
                          if (!may(decision)) return;
                          await client.respond(approval.id, { decision });
                          if (active()) setApprovals((entries) => entries.filter((entry) => entry.id !== approval.id));
                        })}>{decision === "accept" ? "Approve once" : "Decline"}</button>
                      ))}
                    </div>
                  );
                })}
                <form onSubmit={(event) => { event.preventDefault(); void submit(); }}>
                  <label>Message<textarea rows={3} value={draft} onChange={(event) => setDraft(event.target.value)} /></label>
                  <button type="submit" className="primary" disabled={busy || turnPending || !draft.trim()}>Send</button>
                  {turnPending ? <span role="status"> Ragon is working on {host}.</span> : null}
                  {turnId ? <button type="button" disabled={busy} onClick={() => void run(async () => {
                    await client.request("turn/interrupt", { threadId: thread.id, turnId });
                  })}>Stop turn</button> : null}
                </form>
              </>
            )}
            <div className="dialog-actions">
              <button onClick={disconnect}>Disconnect</button>
              <button onClick={onClose}>Close</button>
            </div>
          </>
        )}
        {error ? <p role="alert">{error}</p> : null}
      </section>
    </div>
  );
}
