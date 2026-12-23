import { ActionForm } from "../../ActionForm";
import { en } from "../../english";
import type { Action, AdminTransport, NodeInfo, Session } from "../../transport";
import { remedies, type FailedStart, type StartFailure } from "./startFailure";

/** After a failed start: the one-click retry for its cause, each a typed `server.start` through the usual confirm dialog.
 * A memory failure from a node that could not read its smallest context is named even when that leaves no retry. */
export function StartRecovery({ failure, attempt, start, node, session, transport, openJob }: {
  failure: StartFailure | undefined; attempt: FailedStart; start: Action | undefined;
  node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void;
}) {
  const offered = start ? remedies(failure, attempt, start.accepts) : [];
  if (!failure || !start) return null;
  if (offered.length === 0) return failure === "memory" && attempt.minContext === undefined
    ? <p role="status">{en.startFailureCause[failure]}</p> : null;
  return <section aria-label={en.startRecovery}>
    <p role="status">{en.startFailureCause[failure]}</p>
    {offered.map(remedy => {
      const action: Action = { ...start, label: remedy.label, inputs: {}, effect: remedy.effect };
      // When refresh changes the retry, close its dialog and require confirmation of the new inputs.
      const key = JSON.stringify([node.id, remedy.key, Object.entries(remedy.inputs).sort()]);
      return <ActionForm key={key} {...{ action, node, session, transport, openJob }} fixedInputs={remedy.inputs} unanchored />;
    })}
  </section>;
}
