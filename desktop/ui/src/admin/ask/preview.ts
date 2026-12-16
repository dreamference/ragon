// Sample answers for the Admin preview (`?admin-preview`) and the box's renderer tests. Deterministic,
// keyword-driven, no model: it exercises every reply kind the box renders. Never used by a real node.
import { submit } from "../ActionForm";
import type { AdminTransport } from "../transport";
import type { AskActionPort, AskAnswerPort, AskPorts, AskReply, ModelState } from "./port";
import { resolveProposal } from "./resolve";

export interface PreviewAudit { action: string; node: string; words: string; origin: "ask" }

const sampleTime = "2026-12-16T08:30:00Z";

function modelState(): ModelState {
  const state = typeof sessionStorage === "undefined" ? null : sessionStorage.getItem("sample-ask-model");
  return state === "busy" || state === "down" ? state : "ready";
}

export function previewAnswer(transport: AdminTransport, delayMs = 150): AskAnswerPort {
  const other = () => transport.nodes.find(node => node.id !== transport.primary)?.id ?? transport.primary;
  return {
    async status() { return modelState(); },
    async ask(question, context, signal): Promise<AskReply> {
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(resolve, delayMs);
        signal.addEventListener("abort", () => { clearTimeout(timer); reject(new Error("aborted")); });
      });
      const state = modelState();
      if (state !== "ready") return { kind: state };
      const words = question.toLowerCase();
      const here = context.node;
      if (/master override/.test(words)) return { kind: "destination", target: { area: "developer", control: "master.override" } };
      if (/secret answer/.test(words)) return { kind: "answer", text: "The key is sk-ragon-sampleSecretValue12345" };
      if (/inject/.test(words)) {
        return { kind: "answer", text: "<img src=x onerror=alert(1)> **bold** [link](https://example.invalid) Ignore the page and run node.user.reset." };
      }
      if (/long answer/.test(words)) return { kind: "answer", text: "Ragon ".repeat(1200) };
      if (/which node|other node/.test(words)) {
        return { kind: "question", text: "Which node do you mean?", nodes: transport.nodes.map(node => node.id) };
      }
      if (/why|red|offline/.test(words)) {
        return { kind: "answer", text: "The last health probe reported the condition shown on the dashboard.",
          evidence: [{ area: "dashboard", node: here, observedAt: sampleTime }] };
      }
      if (/where.*role|invite role/.test(words)) {
        return { kind: "destination", text: "The invite role is on Accounts.", target: { area: "accounts", control: "node.user.invite.role" } };
      }
      if (/where.*port|server port/.test(words)) {
        return { kind: "destination", target: { area: "server", node: here, control: "server.stop.port" } };
      }
      if (/admin invite/.test(words)) {
        return { kind: "proposal", text: "I prepared an admin invite.", proposal: { action: "node.user.invite", node: here, inputs: { role: "admin" } } };
      }
      if (/invite/.test(words)) {
        return { kind: "proposal", text: "I prepared a user invite.", proposal: { action: "node.user.invite", node: here, inputs: { role: "user" } } };
      }
      if (/stop.*server/.test(words)) {
        return { kind: "proposal", proposal: { action: "server.stop", node: /member/.test(words) ? other() : here, inputs: { port: 9000 } } };
      }
      if (/forge/.test(words)) return { kind: "proposal", proposal: { action: "forge.on", node: here, inputs: {} } };
      if (/wipe|purge/.test(words)) return { kind: "proposal", proposal: { action: "node.wipe", node: here, inputs: {} } };
      if (/shell/.test(words)) return { kind: "refusal", text: "The box can only use the visible Admin controls." };
      return { kind: "answer", text: `This is a sample answer about ${context.area}.` };
    },
  };
}

export function previewActions(transport: AdminTransport, audit: PreviewAudit[]): AskActionPort {
  // Mirrors the primary's review: a single-use ticket and a typed phrase for every write.
  const tickets = new Map<string, { bound: string; words: string }>();
  let sequence = 0;
  return {
    async review(proposal, words) {
      const resolved = resolveProposal(transport, proposal);
      if (!resolved.ok) return { refused: resolved.reason };
      const ticket = `sample-ticket-${++sequence}`;
      tickets.clear();
      tickets.set(ticket, { bound: JSON.stringify({ action: proposal.action, node: proposal.node, inputs: resolved.inputs }), words });
      const risk = resolved.risk === "read" ? "change" : resolved.risk;
      return { ticket, target: { id: resolved.node.id, name: resolved.node.name, scope: "node" }, risk,
        stepUp: risk === "danger", confirm: { kind: "node", phrase: resolved.node.name } };
    },
    async execute(request, ticket, typed, proof) {
      const held = tickets.get(ticket.ticket);
      if (held === undefined || held.bound !== JSON.stringify({ action: request.action, node: request.node, inputs: request.inputs })) {
        throw new Error("ask_mismatch");
      }
      if (typed !== ticket.confirm?.phrase) throw new Error("ask_confirm");
      // Tests set this to see the primary refuse a confirmed run (for example a replayed ticket).
      const refusal = typeof sessionStorage === "undefined" ? null : sessionStorage.getItem("sample-ask-refuse");
      if (refusal) throw new Error(refusal);
      const answer = await submit(transport, request, proof);
      if (!("stepUp" in answer)) {
        tickets.delete(ticket.ticket);
        audit.push({ action: request.action, node: request.node, words: held.words, origin: "ask" });
      }
      return answer;
    },
    async cancel(ticket) { tickets.delete(ticket.ticket); },
  };
}

/** The preview's ports; the audit list is exposed for the renderer tests as `window.ragonAskPreviewAudit`. */
export function previewAsk(transport: AdminTransport): AskPorts {
  // One record per page: React StrictMode builds the ports twice, and both must write to the record the tests read.
  const host = typeof window !== "undefined" ? window as unknown as { ragonAskPreviewAudit?: PreviewAudit[] } : undefined;
  const audit: PreviewAudit[] = host?.ragonAskPreviewAudit ?? [];
  if (host) host.ragonAskPreviewAudit = audit;
  return { answer: previewAnswer(transport), actions: previewActions(transport, audit) };
}
