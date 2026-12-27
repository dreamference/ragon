import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { formatDateTime } from "../../../../i18n";
import { Dialog, OnceValueRow } from "../../../ActionForm";
import { askAnchor, askRow } from "../../../ask/anchors";
import type { AdminTransport, Session } from "../../../transport";
import { usePrimaryRun } from "../primaryRun";
import { capInputs, capValue, readNodes, seatsInUse, type NodeRow, type NodesView, MOST_CAP } from "./nodeRows";
import { tableText as text } from "./text";

export const REFRESH_MS = 10_000;

interface Controls {
  offered(id: string): boolean;
  busy: boolean;
  drain(row: NodeRow): void;
  pair(row: NodeRow): void;
  addAgain(row: NodeRow): void;
  saveCap(row: NodeRow, cap: number | null): void;
  saveUserCap(cap: number | null): void;
}

function CapForm({ label, button, hint, value, most, disabled, save, anchor, control }: {
  label: string; button: string; hint: string; value: number | null; most: number | null;
  disabled: boolean; save(cap: number | null): void; anchor: object; control: string;
}) {
  const [typed, setTyped] = useState(value === null ? "" : String(value));
  const [refused, setRefused] = useState(false);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const cap = capValue(typed, most);
    setRefused(cap === undefined);
    if (cap !== undefined) save(cap);
  };
  return <form onSubmit={submit}>
    <input {...anchor} data-admin-control={control} type="text" inputMode="numeric" size={4} aria-label={label} title={hint}
      aria-invalid={refused || undefined} disabled={disabled} value={typed} placeholder={most === null ? undefined : String(most)}
      onChange={event => { setTyped(event.target.value); setRefused(false); }} />{" "}
    <button type="submit" disabled={disabled} aria-label={button}>{text.capSave}</button>
    {refused && <p role="alert">{text.capRange(String(most ?? MOST_CAP))}</p>}
  </form>;
}

/** What stands under the state: the page's own words for a reason, and what the primary adds to them. */
function explained({ state, reason, detail, addCommand }: NodeRow): [string, string] {
  // The primary's sentence says the same, in English.
  if (state === "old-way" && addCommand !== null) return [text.oldWayAgain, ""];
  if (state === "old-way") return [text.oldWay, detail];
  if (state === "held-out" && reason === "version") return [text.reasonVersion, detail];
  // The primary's sentence says the same as these two, in English.
  if (state === "certificate" && reason === "node-expired") return [text.reasonNodeExpired, ""];
  if (state === "certificate" && reason === "node-revoked") return [text.reasonNodeRevoked, ""];
  // A reason without a sentence is still named: it is all that the row can tell.
  return ["", detail || (state === "certificate" || state === "held-out" ? reason : "")];
}

function Row({ row, offered, busy, drain, pair, addAgain, saveCap }: { row: NodeRow } & Omit<Controls, "saveUserCap">) {
  const seats = seatsInUse(row);
  const oldWay = row.state === "old-way";
  const paired = row.state !== "unpaired" && !oldWay;
  const [why, detail] = explained(row);
  return <tr>
    <th scope="row">{row.name || row.id}{row.primary && <> ({text.primary})</>}</th>
    <td data-node-state={row.state}><strong>{text.states[row.state]}</strong>
      {why && <p>{why}</p>}{detail && <p>{detail}</p>}
      {row.health && <p data-node-health={row.health.state}><strong>{text.health[row.health.state]}</strong>
        {row.health.reason && <>: {row.health.reason}</>}{row.health.next && <> {row.health.next}</>}</p>}</td>
    <td>{row.version ?? text.unknown}</td>
    <td>{row.sessions === null ? text.unknown : seats === null ? row.sessions : `${row.sessions} / ${seats}`}</td>
    <td>{paired && <CapForm key={String(row.cap)} label={text.capNode(row.name || row.id)} button={text.capSaveNode(row.name || row.id)}
      hint={text.capHint} value={row.cap} most={row.seats}
      disabled={busy || !offered("fleet.cap.set")} save={cap => saveCap(row, cap)} control="nodes.cap"
      anchor={askRow("nodes", "fleet.cap.set", row.id)} />}</td>
    <td>{row.lastError ? <><time dateTime={row.lastError.when}>{text.utcTime(formatDateTime(new Date(row.lastError.when)))}</time>: {row.lastError.text}</> : text.noError}</td>
    <td>{paired && !row.primary && <button {...(row.drained ? askRow("nodes", "node.undrain", row.id) : askRow("nodes", "node.drain", row.id))}
      type="button" data-admin-control="nodes.drain" disabled={busy || !offered(row.drained ? "node.undrain" : "node.drain")}
      aria-label={(row.drained ? text.undrainNode : text.drainNode)(row.name || row.id)} onClick={() => drain(row)}>
      {row.drained ? text.undrain : text.drain}</button>}
      {oldWay && row.addCommand !== null && <button type="button" data-admin-control="nodes.add-again"
        aria-label={text.addAgainNode(row.name || row.id)} onClick={() => addAgain(row)}>{text.addAgain}</button>}
      {oldWay && row.addCommand === null && <button {...askRow("nodes", "node.upgrade", row.id)} type="button" data-admin-control="nodes.pair"
        disabled={busy || !offered("node.upgrade")} aria-label={text.pairNode(row.name || row.id)} onClick={() => pair(row)}>{text.pair}</button>}</td>
  </tr>;
}

/** The table of an answer, without state of its own: the page and the tests share it. */
export function NodesBody({ view, ...controls }: { view: NodesView } & Controls) {
  const { offered, busy, saveUserCap } = controls;
  const userCapHint = view.userCapDefault === null ? text.userCapNone : text.userCapHint(String(view.userCapDefault));
  return <>
    {view.nodes.filter(row => row.secretsLeft).map(row =>
      <p key={row.id} role="alert" data-node-secrets={row.id}>{text.secretsLeft(row.name || row.id)}</p>)}
    {!offered("node.drain") && !offered("node.undrain") && <p>{text.drainUnavailable}</p>}
    {view.nodes.length === 0 ? <p>{text.empty}</p> : <table>
      <thead><tr>{[text.node, text.state, text.version, text.sessions, text.cap, text.lastError, text.actions].map(title =>
        <th key={title} scope="col">{title}</th>)}</tr></thead>
      <tbody>{view.nodes.map(row => <Row key={row.id} row={row} {...controls} />)}</tbody>
    </table>}
    <h3>{text.userCap}</h3>
    <p>{userCapHint}</p>
    <CapForm key={String(view.userCap)} label={text.userCap} button={text.capSave} hint={userCapHint}
      value={view.userCap} most={null} disabled={busy || !offered("fleet.user-cap.set")} save={saveUserCap}
      control="nodes.user-cap" anchor={askAnchor("nodes", "fleet.user-cap.set")} />
  </>;
}

export function NodesTable({ session, transport, openJob }: { session: Session; transport: AdminTransport; openJob(id: string): void }) {
  const [view, setView] = useState<NodesView>();
  const [unread, setUnread] = useState(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<{ text: string; failed?: boolean }>();
  const [asked, setAsked] = useState<NodeRow>();
  const [again, setAgain] = useState<NodeRow>();
  const { run, dialog } = usePrimaryRun(session, transport);
  // Only the newest read is shown: an answer from before a change must not undo it on the page.
  const newest = useRef(0);
  const load = useCallback(async () => {
    const mine = ++newest.current;
    try {
      const answer = readNodes(await transport.read(transport.primary, "fleet.nodes", {}));
      if (mine === newest.current) { setView(answer); setUnread(false); }
    } catch {
      if (mine === newest.current) setUnread(true);
    }
  }, [transport]);
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout>;
    let shown = true;
    const again = async () => {
      await load();
      if (shown) timer = setTimeout(() => void again(), REFRESH_MS);
    };
    void again();
    return () => { shown = false; clearTimeout(timer); newest.current++; };
  }, [load]);

  async function change(id: string, inputs: Parameters<typeof run>[1], about?: NodeRow) {
    setBusy(true);
    setNotice(undefined);
    try {
      const { job } = await run(id, inputs, about && { id: about.id, name: about.name || about.id, state: "online" });
      setNotice({ text: id === "node.upgrade" && about ? text.pairStarted(about.name || about.id) : text.saved });
      // The job says why a node could not be paired; until it can, it works as before.
      if (id === "node.upgrade" && job) openJob(job);
    } catch {
      setNotice({ text: text.notSaved, failed: true });
    }
    await load();
    setBusy(false);
  }
  const decide = (row: NodeRow, go: boolean) => {
    setAsked(undefined);
    if (go) void change(row.drained ? "node.undrain" : "node.drain", { name: row.id }, row);
  };
  return <section aria-label={text.title}>
    <h2 {...askAnchor("nodes", "fleet.nodes")}>{text.title}</h2>
    <p role="status">{notice && !notice.failed ? notice.text : !view && !unread ? text.loading : ""}</p>
    {notice?.failed && <p role="alert">{notice.text}</p>}
    {unread && <p role="alert">{text.failed}</p>}
    {view && <NodesBody view={view} busy={busy} offered={id => transport.catalogue(transport.primary).some(entry => entry.id === id)}
      drain={setAsked} addAgain={setAgain} pair={row => void change("node.upgrade", { name: row.id }, row)} saveCap={(row, cap) => void change("fleet.cap.set", { node: row.id, ...capInputs(cap) }, row)}
      saveUserCap={cap => void change("fleet.user-cap.set", capInputs(cap))} />}
    <button type="button" data-admin-control="nodes.refresh" disabled={busy} onClick={() => void load()}>{text.refresh}</button>
    {asked && <Dialog title={(asked.drained ? text.undrainNode : text.drainNode)(asked.name || asked.id)} close={() => decide(asked, false)}>
      <p>{(asked.drained ? text.undrainConfirm : text.drainConfirm)(asked.name || asked.id)}</p>
      <button type="button" data-admin-control="nodes.drain-cancel" onClick={() => decide(asked, false)}>{text.cancel}</button>
      <button type="button" data-admin-control="nodes.drain-confirm" onClick={() => decide(asked, true)}>{text.confirm}</button>
    </Dialog>}
    {again?.addCommand && <Dialog title={text.addAgainNode(again.name || again.id)} close={() => setAgain(undefined)}>
      <p>{text.addAgainHow(again.name || again.id, view?.nodes.find(row => row.primary)?.name || transport.primary)}</p>
      <OnceValueRow label={text.addAgainCommand} value={again.addCommand} />
      <button type="button" data-admin-control="nodes.add-again-close" onClick={() => setAgain(undefined)}>{text.close}</button>
    </Dialog>}
    {dialog}
  </section>;
}
