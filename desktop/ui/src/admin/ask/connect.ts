// The production Ask ports, built once per Admin connection beside connectAdmin (App.tsx). The answer
// port asks askAdmin and adminReference over the page's own connection (transport.askAnswer); the action
// port is the page's own adapter over the connected transport, so a proposal the administrator
// confirms in the page runs the route a click runs, with its review ticket, step-up and checks.
import { createAskActionPort } from "../askActions/askActions";
import { AskAdvisorError, AskModeUnknownError, type AdminTransport, type AskMode } from "../transport";
import { createAskAnswerPort } from "./answer";
import type { AskActionPort, AskPorts, AskProposal } from "./port";
import { resolveAction, resolveProposal } from "./resolve";

export function connectAsk(transport: AdminTransport): AskPorts {
  const answer = createAskAnswerPort(async ({ operation, inputs }) => {
    if (!transport.askAnswer) throw new Error("unavailable");
    return transport.askAnswer(operation, inputs);
  });
  return {
    answer: {
      ...answer,
      async ask(question, context, signal) {
        const reply = await answer.ask(question, context, signal);
        if (reply.kind === "proposal") await readNamedLists(transport, reply.proposal);
        return reply;
      },
    },
    actions: actingOnly(createAskActionPort(transport), transport),
  };
}

export { AskAdvisorError, AskModeUnknownError } from "../transport";

/**
 * A proposal may name something the open page has not listed: an account made since it read its lists, or
 * a list another page shows. The action's lists are read again before the reply is shown, so the card is
 * checked against what the node holds now; a list that cannot be read stays as it was.
 */
async function readNamedLists(transport: AdminTransport, proposal: AskProposal): Promise<void> {
  const checked = resolveProposal(transport, proposal);
  const owner = resolveAction(transport, proposal);
  if (checked.ok || checked.reason !== "inputs" || !owner.ok || !transport.fetchPicks) return;
  const lists = Object.values(owner.action.inputs)
    .flatMap(({ kind }) => typeof kind === "string" ? /^(?:list:)?pick:(.+?)\??$/.exec(kind)?.[1] ?? [] : []);
  await Promise.allSettled([...new Set(lists)].map(list => transport.fetchPicks!(owner.node.id, list)));
}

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
