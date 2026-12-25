import { useEffect, useRef, useState } from "react";
import { Dialog } from "../ActionForm";
import type { NodeInfo } from "../transport";
import { resolveRootStep, rootMessage, runRootStep, type Approve, type RootState, type RootStepSpec, type RootTransport } from "./rootFlow";
import { rootText as t } from "./text";

/** The view of a state, with no hooks: the dialog body and the tests share it. No field takes a system password. */
export function RootBody({ state, check, run, close }: {
  state: RootState; check(): void; run(): void; close(): void;
}) {
  return <>
    <p role="status">{rootMessage(state)}</p>
    {state.phase === "manual" && <>
      <p>{t["admin.root.installIntro"]}</p><code>{state.install}</code>
      <p><code>{state.command}</code></p>
      <button type="button" onClick={check}>{t["admin.root.checkAgain"]}</button>
    </>}
    {state.phase === "helper" && <button type="button" onClick={run}>{t["admin.root.run"]}</button>}
    <button type="button" onClick={close}>{state.phase === "done" ? t["admin.root.close"] : t["admin.root.cancel"]}</button>
  </>;
}

export function RootStep({ node, step, transport, approve, close }: {
  node: NodeInfo; step: RootStepSpec; transport: RootTransport; approve?: Approve; close(): void;
}) {
  const [state, setState] = useState<RootState>({ phase: "probing" });
  const active = useRef(true);
  useEffect(() => { active.current = true; return () => { active.current = false; }; }, []);
  const probe = (again: boolean) => {
    setState({ phase: "probing" });
    void resolveRootStep(transport, node.id, step, again).then(next => { if (active.current) setState(next); });
  };
  useEffect(() => probe(false), []); // eslint-disable-line react-hooks/exhaustive-deps
  return <Dialog title={t["admin.root.title"]} close={close}>
    <RootBody state={state} close={close} check={() => probe(true)}
      run={() => void runRootStep(transport, node.id, step, approve, () => setState({ phase: "approving" }))
        .then(next => { if (active.current) setState(next); })} />
  </Dialog>;
}
