import { ActionForm } from "../../ActionForm";
import { en } from "../../english";
import type { Action, AdminTransport, Inputs, NodeInfo, Request, Session } from "../../transport";
import { remedies, type StartFailure } from "./startFailure";

/** After a failed start: the one-click retry for its cause, each a typed `server.start` through the usual confirm dialog. */
export function StartRecovery({ failure, failedContext, status, start, node, session, transport, openJob }: {
  failure: StartFailure | undefined; failedContext?: unknown; status: Record<string, unknown> | undefined; start: Action | undefined;
  node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void;
}) {
  const offered = start ? remedies(failure, status, failedContext) : [];
  if (!failure || !start || offered.length === 0) return null;
  return <section aria-label={en.startRecovery}>
    <p role="status">{en.startFailureCause[failure]}</p>
    {offered.map(remedy => {
      const add = (inputs: Inputs): Inputs => ({ ...inputs, ...remedy.inputs });
      const withRemedy = (request: Request): Request => ({ ...request, inputs: add(request.inputs) });
      const action: Action = { ...start, label: remedy.label, inputs: {},
        effect: name => remedy.effect(name), command: inputs => start.command(add(inputs)) };
      const retry: AdminTransport = {
        ...transport,
        run: (request, token) => transport.run(withRemedy(request), token),
        stepUp: (request, proof) => transport.stepUp(withRemedy(request), proof),
      };
      return <ActionForm key={remedy.key} {...{ action, node, session, openJob }} transport={retry} unanchored />;
    })}
  </section>;
}
