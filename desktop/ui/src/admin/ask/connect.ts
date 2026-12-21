// The production Ask ports, built once per Admin connection beside connectAdmin (App.tsx). The answer
// port asks askAdmin and adminReference over the page's own connection (transport.askAnswer); the action
// port is the page's own adapter over the connected transport, so a proposal the administrator
// confirms in the page runs the route a click runs, with its review ticket, step-up and checks.
import { createAskActionPort } from "../askActions/askActions";
import { AskAdvisorError, AskModeUnknownError, type AdminTransport, type AskMode } from "../transport";
import { createAskAnswerPort } from "./answer";
import type { AskActionPort, AskPorts } from "./port";

export function connectAsk(transport: AdminTransport): AskPorts {
  return {
    answer: createAskAnswerPort(async ({ operation, inputs }) => {
      if (!transport.askAnswer) throw new Error("unavailable");
      return transport.askAnswer(operation, inputs);
    }),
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
  const { cancel, discard } = port;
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
      async cancel(ticket, review) {
        const now = await mode();
        if (now === "unknown") throw new AskModeUnknownError();
        // An advisor node holds no review a kept ticket could still run (it refuses every Ask step).
        if (now === "acting") await cancel(ticket, review);
      },
    }),
    // Discard before a ticket exists: the primary ends the review itself, and the card waits for its answer.
    ...(discard && {
      async discard(review, intent) {
        const now = await mode();
        if (now === "unknown") throw new AskModeUnknownError();
        if (now === "acting") await discard(review, intent);
      },
    }),
  };
}
