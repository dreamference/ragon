import { useEffect, useState } from "react";
import { loadPlacement, placementLines, reservedLabel, setDrain, setRule, type Loaded, type PlacementTransport, type PlacementView } from "./placementFlow";
import { placementText as t } from "./text";

/** The view of a loaded page, with no hooks: the page and the tests share it. */
export function PlacementBody({ view, toggleAccepts, toggleDrain }: {
  view: PlacementView; toggleAccepts(node: string, accepts: boolean): void; toggleDrain(node: string, drain: boolean): void;
}) {
  return <>
    <h3>{t["admin.placement.nodes"]}</h3>
    <table><tbody>{view.nodes.map(n => <tr key={n.node}>
      <th scope="row">{n.node}</th>
      <td><label><input type="checkbox" checked={n.accepts} onChange={e => toggleAccepts(n.node, e.target.checked)} />
        {t["admin.placement.accepts"]}</label></td>
      <td>{t["admin.placement.reserved"]}: {reservedLabel(n.reservedFor)}</td>
      <td>{n.drained && <span>{t["admin.placement.drained"]} </span>}
        <button type="button" onClick={() => toggleDrain(n.node, !n.drained)}>
          {n.drained ? t["admin.placement.undrain"] : t["admin.placement.drain"]}</button></td>
    </tr>)}</tbody></table>
    <h3>{t["admin.placement.recent"]}</h3>
    {view.recent.length === 0 ? <p>{t["admin.placement.empty"]}</p> : <ul>{view.recent.map((p, i) => <li key={`${p.task}-${i}`}>
      <strong>{p.task}</strong>{placementLines(p).map((line, j) => <p key={j}>{line}</p>)}</li>)}</ul>}
  </>;
}

export function Placement({ node, transport, confirm }: {
  node: string; transport: PlacementTransport; confirm(line: string): Promise<boolean>;
}) {
  const [state, setState] = useState<Loaded>({ phase: "loading" });
  const [error, setError] = useState(false);
  const reload = () => { void loadPlacement(transport).then(setState); };
  useEffect(reload, [transport]);
  const after = (ok: boolean) => { setError(!ok); reload(); };
  return <section>
    <h2>{t["admin.placement.title"](node)}</h2>
    {state.phase === "loading" && <p role="status">{t["admin.placement.loading"]}</p>}
    {state.phase === "failed" && <p role="alert">{t["admin.placement.failed"]}</p>}
    {error && <p role="alert">{t["admin.placement.setFailed"]}</p>}
    {state.phase === "ready" && <PlacementBody view={state.view}
      toggleAccepts={(name, accepts) => { const row = state.view.nodes.find(n => n.node === name);
        void setRule(transport, name, accepts, row?.reservedFor ?? null).then(after); }}
      toggleDrain={(name, drain) => { void setDrain(transport, name, drain, confirm).then(after); }} />}
  </section>;
}
