import { Confirmation, Dialog, submit } from "../../ActionForm";
import { askAnchor, askRow } from "../../ask/anchors";
import type { Action, AdminTransport, NodeInfo, Request, Session } from "../../transport";
import { useEffect, useMemo, useState } from "react";
import { loadPlacement, placementLines, reservedLabel, setDrain, setRule, type Loaded, type PlacementTransport, type PlacementView } from "./placementFlow";
import { placementText as t } from "./text";

/** The view of a loaded page, with no hooks: the page and the tests share it. */
export function PlacementBody({ view, toggleAccepts, toggleDrain, offered }: {
  view: PlacementView; offered?(id: string): boolean; toggleAccepts(node: string, accepts: boolean): void; toggleDrain(node: string, drain: boolean): void;
}) {
  return <>
    {view.setAside && <p role="status">{t["admin.placement.setAside"]}</p>}
    <h3>{t["admin.placement.nodes"]}</h3>
    {offered && !offered("node.drain") && !offered("node.undrain") && <p>{t["admin.placement.drainUnavailable"]}</p>}
    <table><tbody>{view.nodes.map(n => <tr key={n.node}>
      <th scope="row">{n.node}</th>
      <td><label {...askRow("nodes", "placement.set", n.node)}><input data-ask-part="placement.set" data-admin-control="placement.accepts" type="checkbox" disabled={offered && !offered("placement.set")} checked={n.accepts} onChange={e => toggleAccepts(n.node, e.target.checked)} />
        {t["admin.placement.accepts"]}</label></td>
      <td>{t["admin.placement.reserved"]}: {reservedLabel(n.reservedFor)}</td>
      <td>{n.drained && <span>{t["admin.placement.drained"]} </span>}
        <button {...(n.drained ? askRow("nodes", "node.undrain", n.node) : askRow("nodes", "node.drain", n.node))} data-admin-control="placement.drain" type="button" disabled={offered && !offered(n.drained ? "node.undrain" : "node.drain")} onClick={() => toggleDrain(n.node, !n.drained)}>
          {n.drained ? t["admin.placement.undrain"] : t["admin.placement.drain"]}</button></td>
    </tr>)}</tbody></table>
    <h3>{t["admin.placement.recent"]}</h3>
    {view.recent.length === 0 ? <p>{t["admin.placement.empty"]}</p> : <ul>{view.recent.map((p, i) => <li key={`${p.task}-${i}`}>
      <strong>{p.task}</strong>{placementLines(p).map((line, j) => <p key={j}>{line}</p>)}</li>)}</ul>}
  </>;
}

export function Placement({ transport, confirm, offered }: {
  transport: PlacementTransport; offered?(id: string): boolean; confirm(line: string): Promise<boolean>;
}) {
  const [state, setState] = useState<Loaded>({ phase: "loading" });
  const [error, setError] = useState(false);
  const [setAside, setSetAside] = useState(false);
  const reload = () => { void loadPlacement(transport).then(loaded => {
    if (loaded.phase === "ready" && loaded.view.setAside) setSetAside(true);
    setState(loaded);
  }); };
  useEffect(reload, [transport]);
  const after = (ok: boolean) => { setError(!ok); reload(); };
  return <section>
    <h2 {...askAnchor("nodes", "placement.show")}>{t["admin.placement.title"]}</h2>
    {state.phase === "loading" && <p role="status">{t["admin.placement.loading"]}</p>}
    {state.phase === "failed" && <p role="alert">{t["admin.placement.failed"]}</p>}
    {error && <p role="alert">{t["admin.placement.setFailed"]}</p>}
    {state.phase === "ready" && <PlacementBody offered={offered} view={setAside ? { ...state.view, setAside: true } : state.view}
      toggleAccepts={(name, accepts) => { const row = state.view.nodes.find(n => n.node === name);
        void setRule(transport, name, accepts, row?.reservedFor ?? null, () => setSetAside(true)).then(after); }}
      toggleDrain={(name, drain) => { void setDrain(transport, name, drain, confirm).then(after); }} />}
  </section>;
}

export function NodePlacement({ session, transport }: { session: Session; transport: AdminTransport }) {
  const [dialog, setDialog] = useState<{ action: Action; request: Request; target: NodeInfo; finish(value?: string): void }>();
  const [approval, setApproval] = useState<{ line: string; finish(approved: boolean): void }>();
  const api = useMemo<PlacementTransport>(() => ({
    async run(id, inputs) {
      const action = transport.catalogue(transport.primary).find(entry => entry.id === id);
      if (!action) throw Error();
      if (id === "placement.show") return transport.read(transport.primary, id, {});
      const field = id === "placement.set" ? "node" : "name";
      const matches = transport.nodes.filter(item => item.name === inputs[field] || item.id === inputs[field]);
      if (matches.length !== 1) throw Error();
      const target = matches[0];
      const request = { node: transport.primary, action: id, inputs: { ...inputs, [field]: target.id } };
      const prompt = () => new Promise<string | undefined>(finish =>
        setDialog({ action, target, request, finish }));
      const first = await transport.run(request);
      if (!("stepUp" in first)) {
        if (first.ok === false || first.greyed) throw Error();
        return first;
      }
      const proof = await prompt();
      if (!proof) throw Error();
      const result = await submit(transport, request, proof);
      if ("stepUp" in result || result.ok === false || result.greyed) throw Error();
      return result;
    },
  }), [transport]);
  const finish = (value?: string) => { dialog?.finish(value); setDialog(undefined); };
  const decide = (approved: boolean) => { approval?.finish(approved); setApproval(undefined); };
  return <><Placement transport={api} confirm={line => new Promise(finish => setApproval({ line, finish }))}
    offered={id => transport.catalogue(transport.primary).some(entry => entry.id === id)} />
    {approval && <Dialog title={t["admin.placement.nodes"]} close={() => decide(false)}>
      <p>{approval.line}</p>
      <button data-admin-control="placement.cancel" onClick={() => decide(false)}>{t["admin.placement.cancel"]}</button>
      <button data-admin-control="placement.confirm" onClick={() => decide(true)}>{t["admin.placement.confirm"]}</button>
    </Dialog>}
    {dialog && <Confirmation action={dialog.action} node={dialog.target} inputs={dialog.request.inputs}
      accounts={session.accounts} stepUp close={() => finish()} confirm={finish} />}</>;
}
