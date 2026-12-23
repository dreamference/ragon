import { useMemo, useState, type ReactNode } from "react";
import { Confirmation, submit } from "../../ActionForm";
import type { Action, AdminTransport, Inputs, NodeInfo, Request, Result, Session } from "../../transport";

export interface PrimaryRun {
  /** Runs one action on the primary; `about` is the node it changes, when that is another one. */
  run(id: string, inputs: Inputs, about?: NodeInfo): Promise<Result>;
  /** The step-up dialog while an action waits for its proof. */
  dialog: ReactNode;
}

/** Runs actions of the primary, asking for the step-up proof when it wants one. Rejects when nothing was done. */
export function usePrimaryRun(session: Session, transport: AdminTransport): PrimaryRun {
  const [asked, setAsked] = useState<{ action: Action; request: Request; target: NodeInfo; finish(value?: string): void }>();
  const run = useMemo(() => async (id: string, inputs: Inputs, about?: NodeInfo) => {
    const action = transport.catalogue(transport.primary).find(entry => entry.id === id);
    const target = about ?? transport.nodes.find(item => item.id === transport.primary);
    if (!action || !target) throw new Error(id);
    const request = { node: transport.primary, action: id, inputs };
    const first = await transport.run(request);
    if (!("stepUp" in first)) {
      if (first.ok === false || first.greyed) throw new Error(id);
      return first;
    }
    const proof = await new Promise<string | undefined>(finish => setAsked({ action, target, request, finish }));
    if (!proof) throw new Error(id);
    const result = await submit(transport, request, proof);
    if ("stepUp" in result || result.ok === false || result.greyed) throw new Error(id);
    return result;
  }, [transport]);
  const finish = (value?: string) => { asked?.finish(value); setAsked(undefined); };
  return { run, dialog: asked && <Confirmation action={asked.action} node={asked.target} inputs={asked.request.inputs}
    accounts={session.accounts} stepUp close={() => finish()} confirm={finish} /> };
}
