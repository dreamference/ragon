// The production Ask ports, built once per Admin connection beside connectAdmin (App.tsx). The answer
// port asks askAdmin and adminReference as Admin messages on the same send as the page; the action
// port is the page's own adapter over the connected transport, so a proposal the administrator
// confirms in the page runs the route a click runs, with its review ticket, step-up and checks.
import { createAskActionPort } from "../askActions/askActions";
import type { AdminTransport } from "../transport";
import { createAskAnswerPort } from "./answer";
import type { AskActionPort, AskPorts } from "./port";

export type AdminSend = (message: { type: string } & Record<string, unknown>) =>
  Promise<{ status: number; body: unknown; retryAfter?: number }>;

export function connectAsk(send: AdminSend, transport: AdminTransport): AskPorts {
  return {
    // The type comes last: an input can never rename the message.
    answer: createAskAnswerPort(call => send({ ...call.inputs, type: `admin/v1/${call.operation}` })),
    actions: actingOnly(createAskActionPort(transport), transport),
  };
}

/** A card's request refused on the page because the node is an advisor (nothing was sent). */
export class AskAdvisorError extends Error {
  constructor() {
    super("ask_advisor");
  }
}

/**
 * The review card's port, only while the node is acting. Before a card reviews, runs or cancels anything
 * it reads the node's mode again (a read, `admin/nodes`): a card kept from an acting node that has since
 * restarted as an advisor sends nothing, and the box drops it (the read flips the transport's mode).
 */
export function actingOnly(port: AskActionPort, transport: AdminTransport): AskActionPort {
  const acting = async () => {
    if (transport.askMode?.() !== "acting") return false;
    return (transport.refreshAskMode ? await transport.refreshAskMode() : "advisor") === "acting";
  };
  const { cancel } = port;
  return {
    async review(proposal, words) {
      return await acting() ? port.review(proposal, words) : { refused: "ask_advisor" };
    },
    async execute(request, ticket, typed, proof) {
      if (!await acting()) throw new AskAdvisorError();
      return port.execute(request, ticket, typed, proof);
    },
    ...(cancel && {
      async cancel(ticket) {
        if (await acting()) await cancel(ticket);
      },
    }),
  };
}
