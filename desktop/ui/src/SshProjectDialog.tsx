import { useEffect, useMemo, useRef, useState } from "react";
import { approvalScope, Asked, askedItem, changeLines, mayAnswer, plainLine } from "./approval-scope";
import { sshProject } from "./bridge";
import { behindTheGate } from "./account";
import { ScopeLines, ScopeUnshown } from "./ScopeLines";
import { RpcClient } from "./rpc";
import type { Thread } from "./protocol/v2/Thread";
import type { ServerRequest } from "./protocol/ServerRequest";

type Approval = Extract<ServerRequest, { method: "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" }>;

function history(thread: Thread): Array<{ label: string; text: string }> {
  return thread.turns.flatMap((turn) => turn.items.flatMap((item) => {
    if (item.type === "agentMessage") return [{ label: "Ragon", text: item.text }];
    if (item.type === "userMessage") return [{ label: "You", text: item.content.map((entry) => entry.type === "text" ? entry.text : "").join("\n") }];
    return [];
  }));
}

/** One line for each thing a file-change approval allows; empty when the host named nothing. */
function changeScope(grantRoot: string | null | undefined, files: readonly string[]): string[] {
  return [...(grantRoot ? [`Write anywhere under ${plainLine(grantRoot)} until this chat ends`] : []), ...files];
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value);

/**
 * The lines of a list of changes where every entry the card cannot read names no operation, each such entry as
 * a change of unknown kind (tracker #3967); null for any other list. It only shows them: such a request is still
 * refused an approval, as every request whose changes cannot be read.
 */
function unknownKindLines(changes: unknown): string[] | null {
  if (!Array.isArray(changes)) return null;
  let unclear = false;
  const lines = changes.map((change) => {
    const [line] = changeLines([change]);
    if (line) return line;
    if (!isRecord(change) || typeof change.path !== "string" || !change.path.trim() || !Object.keys(change).every((key) => ["path", "kind", "diff"].includes(key))) return null;
    // Only an entry that names no operation at all; one that names an operation not known here names no file.
    if (change.kind != null) return null;
    unclear = true;
    return `Unknown change to ${plainLine(change.path)}`;
  });
  return unclear && lines.every((line) => line !== null) ? (lines as string[]) : null;
}

/** The changes each file-change item last named, as the host sent them: only to show an entry the card cannot read. */
function toldChanges(message: unknown): [string, unknown][] {
  if (!isRecord(message) || !isRecord(message.params)) return [];
  const { method, params } = message;
  if (method === "item/fileChange/patchUpdated") return typeof params.itemId === "string" ? [[params.itemId, params.changes]] : [];
  if (method !== "item/started" && method !== "item/completed") return [];
  const item = params.item;
  return isRecord(item) && item.type === "fileChange" && typeof item.id === "string" ? [[item.id, item.changes]] : [];
}

export function SshProjectDialog({ onClose, accountRefusal }: { onClose(): void; accountRefusal(): string | null }) {
  const client = useMemo(() => new RpcClient(sshProject.transport), []);
  const requireAccount = () => {
    const refused = accountRefusal();
    if (refused) throw new Error(refused);
  };
  client.mayLeave = (method) => {
    if (!behindTheGate(method)) requireAccount();
  };
  const [host, setHost] = useState("");
  const [folder, setFolder] = useState("");
  const [cwd, setCwd] = useState<string | null>(null);
  const [threads, setThreads] = useState<Thread[]>([]);
  const [cursor, setCursor] = useState<string | null>(null);
  const [transcript, setTranscript] = useState<Array<{ label: string; text: string }>>([]);
  const [draft, setDraft] = useState("");
  const [turnPending, setTurnPending] = useState(false);
  const [turnId, setTurnId] = useState<string | null>(null);
  const [stopRequested, setStopRequested] = useState(false);
  const stopPending = useRef<{ threadId: string; sent: boolean } | null>(null);
  const [thread, setThread] = useState<Thread | null>(null);
  const [approvals, setApprovals] = useState<Approval[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  // The approvals waiting, up to the last message that came, drawn or not; its version draws the cards again.
  const [asked] = useState(() => new Asked());
  const [, drawAsked] = useState(0);
  const told = useRef(new Map<string, unknown>());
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
    stopPending.current = null;
    setStopRequested(false);
    setApprovals([]);
    asked.clear();
    told.current.clear();
    setTranscript([]);
    setDraft("");
    setBusy(false);
    streamed.current = "";
  };
  const failed = (reason: unknown) => setError(reason instanceof Error ? reason.message : String(reason));
  const finishStop = () => {
    stopPending.current = null;
    setStopRequested(false);
  };
  const interrupt = (threadId: string, id: string) => {
    const pending = stopPending.current;
    if (!pending || pending.threadId !== threadId || pending.sent) return;
    pending.sent = true;
    const generation = lifecycle.current;
    void client.interruptTurn(threadId, id)
      .catch((reason: unknown) => { if (lifecycle.current === generation) failed(reason); })
      .finally(() => { if (stopPending.current === pending) finishStop(); });
  };
  const stop = () => {
    if (!thread || stopPending.current) return;
    stopPending.current = { threadId: thread.id, sent: false };
    setStopRequested(true);
    setError("");
    if (turnId) interrupt(thread.id, turnId);
  };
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

  client.onMessage = (message) => {
    const before = asked.version;
    for (const [id, changes] of toldChanges(message)) told.current.set(id, changes);
    // One that a newer request took the place of has no card any more, whatever the newer one is.
    const ended = asked.take(message).map(({ id }) => id);
    if (ended.length) setApprovals((pending) => pending.filter((entry) => !ended.includes(entry.id)));
    if (asked.version !== before) drawAsked(asked.version);
  };
  client.onNotification = (notice) => {
    if (notice.method === "turn/started") {
      streamed.current = "";
      setTurnId(notice.params.turn.id);
      interrupt(notice.params.threadId, notice.params.turn.id);
      setTurnPending(true);
    } else if (notice.method === "item/agentMessage/delta") {
      streamed.current += notice.params.delta;
    } else if (notice.method === "item/completed" && notice.params.item?.type === "agentMessage") {
      const text = notice.params.item.text;
      setTranscript((entries) => [...entries, { label: "Ragon", text }]);
      streamed.current = "";
    } else if (notice.method === "turn/completed") {
      const text = streamed.current;
      if (text) setTranscript((entries) => [...entries, { label: "Ragon", text }]);
      streamed.current = "";
      setTurnId(null);
      if (!stopPending.current?.sent) finishStop();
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
    requireAccount();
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
    for (const item of answer.thread.turns.flatMap((turn) => turn.items)) {
      if (item.type === "fileChange") told.current.set(item.id, item.changes);
    }
    setThread(answer.thread);
    setTranscript(history(answer.thread));
  });
  const submit = () => thread && !stopPending.current && run(async (active) => {
    const text = draft.trim();
    if (!text) return;
    setTurnPending(true);
    setDraft("");
    setTranscript((entries) => [...entries, { label: "You", text }]);
    try {
      const { turn } = await client.request("turn/start", { threadId: thread.id, input: [{ type: "text", text, text_elements: [] }] });
      if (active()) interrupt(thread.id, turn.id);
    } catch (reason) {
      if (active()) {
        finishStop();
        setTurnPending(false);
        setDraft(draft);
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
                  // What this card shows goes with its answer: the app's own process holds an approval to it.
                  const seen = asked.seen(approval.id);
                  const item = askedItem(seen);
                  // An entry that names no operation is shown as a change of unknown kind, and only declined (tracker #3967).
                  const unclear = file && !item.files?.length ? unknownKindLines(told.current.get(approval.params.itemId)) : null;
                  const scope = file ? changeScope(approval.params.grantRoot, unclear ?? item.files ?? []) : [];
                  const scoped = approvalScope(approval.method, approval.params, item);
                  const may = (decision: "accept" | "decline" | "cancel") => mayAnswer(approval.method, approval.params, item, { decision });
                  return (
                    <div key={approval.id} role="group" aria-label="Approval">
                      <strong>{file ? "Apply changes on the SSH host?" : "Run this command on the SSH host?"}</strong>
                      {file ? (
                        <>
                          {scoped.reason ? <p>{scoped.reason}</p> : null}
                          {scope.length
                            ? <ul>{scope.map((line) => <li key={line}><code>{line}</code></li>)}</ul>
                            : <p>The host did not say which files this changes, so it can only be declined.</p>}
                          {unclear ? <p>The host did not say what it does to every file, so it can only be declined.</p> : null}
                        </>
                      ) : (
                        <>
                          {scoped.command ? <pre>{scoped.command}</pre> : null}
                          {scoped.reason ? <p>{scoped.reason}</p> : null}
                          <ScopeLines lines={scoped.lines} />
                        </>
                      )}
                      <ScopeUnshown unshown={scoped.unshown} state={item.state} where="Answer it in Ragon on the SSH host." />
                      {scoped.unshown.length || item.state || may("accept") ? null : <p className="warn">This request cannot be approved from here. Answer it in Ragon on the SSH host.</p>}
                      {(["accept", "decline", "cancel"] as const).map((decision) => (
                        <button key={decision} disabled={busy || !may(decision) || (unclear !== null && decision === "accept")} onClick={() => void run(async (active) => {
                          // Its turn is over: nothing waits for this answer, and the card goes.
                          if (asked.seen(approval.id)) {
                            if (!may(decision) || (unclear !== null && decision === "accept") || asked.refusal({ id: approval.id, result: { decision }, seen })) return;
                            requireAccount();
                            await client.respond(approval.id, { decision }, seen);
                          }
                          if (active()) setApprovals((entries) => entries.filter((entry) => entry.id !== approval.id));
                        })}>{decision === "accept" ? "Approve once" : decision === "decline" ? "Decline" : "Stop turn"}</button>
                      ))}
                    </div>
                  );
                })}
                <form onSubmit={(event) => { event.preventDefault(); void submit(); }}>
                  <label>Message<textarea rows={3} value={draft} onChange={(event) => setDraft(event.target.value)} /></label>
                  <button type="submit" className="primary" disabled={busy || turnPending || stopRequested || !draft.trim()}>Send</button>
                  {turnPending ? <span role="status"> Ragon is working on {host}.</span> : null}
                  {turnPending ? <button type="button" disabled={stopRequested} onClick={stop}>Stop turn</button> : null}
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
