// The production Ask ports, built once per Admin connection beside connectAdmin (App.tsx). The answer
// port asks askAdmin and adminReference as Admin messages on the same send as the page; the action
// port is the page's own adapter over the connected transport, so a proposal the administrator
// confirms in the page runs the route a click runs, with its review ticket, step-up and checks.
import { createAskActionPort } from "../askActions/askActions";
import type { AdminTransport } from "../transport";
import { createAskAnswerPort } from "./answer";
import type { AskPorts } from "./port";

export type AdminSend = (message: { type: string } & Record<string, unknown>) =>
  Promise<{ status: number; body: unknown; retryAfter?: number }>;

export function connectAsk(send: AdminSend, transport: AdminTransport): AskPorts {
  return {
    // The type comes last: an input can never rename the message.
    answer: createAskAnswerPort(call => send({ ...call.inputs, type: `admin/v1/${call.operation}` })),
    actions: createAskActionPort(transport),
  };
}
