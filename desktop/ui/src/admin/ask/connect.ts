// The production Ask ports, built once per Admin connection beside connectAdmin (App.tsx). The answer
// port asks askAdmin and adminReference as Admin messages on the same send as the page; the action
// port is the page's own adapter over the connected transport, so a proposal the administrator
// confirms in the page runs the route a click runs, with its review ticket, step-up and checks.
import { createAskActionPort } from "../askActions/askActions";
import { AskAdvisorError, AskModeUnknownError, type AdminTransport, type AskMode } from "../transport";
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

export { AskAdvisorError, AskModeUnknownError } from "../transport";

/**
 * The review card's port, only while the node is acting. Before a card reviews, runs or cancels anything
 * it reads the node's mode again (a read, `admin/nodes`): a card kept from an acting node that has since
 * restarted as an advisor sends nothing, and the box drops it (the read flips the transport's mode). A read
 * that fails is neither: nothing is sent, the card keeps its ticket and offers to try again, and a cancel is
 * never reported as done when the node did not receive it.
 */
export function actingOnly(port: AskActionPort, transport: AdminTransport): AskActionPort {
  const mode = async (): Promise<AskMode | "unknown"> => {
    if (transport.askMode?.() !== "acting") return "advisor";
    return transport.refreshAskMode ? await transport.refreshAskMode() : "advisor";
  };
  const { cancel } = port;
  return {
    async review(proposal, words) {
      const now = await mode();
      if (now === "unknown") throw new AskModeUnknownError();
      return now === "acting" ? port.review(proposal, words) : { refused: "ask_advisor" };
    },
    async execute(request, ticket, typed, proof) {
      const now = await mode();
      if (now !== "acting") throw now === "unknown" ? new AskModeUnknownError() : new AskAdvisorError();
      return port.execute(request, ticket, typed, proof);
    },
    ...(cancel && {
      async cancel(ticket) {
        const now = await mode();
        if (now === "unknown") throw new AskModeUnknownError();
        // An advisor node holds no review a kept ticket could still run (it refuses every Ask step).
        if (now === "acting") await cancel(ticket);
      },
    }),
  };
}
