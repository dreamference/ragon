// The trusted page's half of an action the Ask Ragon box asked for (ADMIN_UI §18.2, owner rulings of
// 2026-12-16). The box only proposes; the primary reviews the proposal (`admin/askReview`) and answers
// with the target, the resolved risk and the phrase to type. The page shows that review, collects the
// typed confirmation, any secret or file in its own controls and the step-up, and only then sends the
// ordinary `admin/run` with the review's ticket. What goes back to the box never holds a one-time result.
import { submit } from "../ActionForm";
import { en } from "../english";
import {
  isAskReview,
  needsStepUp,
  type AdminTransport,
  type AskReview,
  type AskReviewRequest,
  type Inputs,
  type Request,
  type Result,
  type StepUpRequired,
} from "../transport";

/** A structured proposal from the box (matches `AskProposal` in `ask/port.ts`). */
export interface AskActionProposal { action: string; node: string; inputs: Inputs }

/** The primary's single-use review ticket as the box UI consumes it (matches `AskTicket` in `ask/port.ts`). */
export interface AskActionTicket {
  ticket: string;
  target: { id: string; name: string; scope?: "node" | "fleet" | "primary" };
  risk: "change" | "risky" | "danger";
  stepUp?: boolean;
  confirm?: { kind: "object" | "node"; phrase: string };
  pageInputs?: string[];
  undo?: AskActionProposal;
}

/** Drop-in transport implementation of `AskActionPort` (`ask/port.ts`) for the Ask box UI. */
export interface AskActionPortAdapter {
  review(
    proposal: AskActionProposal,
    words: string,
  ): Promise<AskActionTicket | { refused: string; error?: string; clearDraft?: boolean; retryAfter?: number }>;
  execute(
    request: Request,
    ticket: Pick<AskActionTicket, "ticket">,
    typed: string | undefined,
    proof?: string,
  ): Promise<Result | StepUpRequired>;
  cancel(ticket: Pick<AskActionTicket, "ticket">): Promise<void>;
}

/** Connects the Ask box UI's `AskActionPort` to `admin/askReview`, `admin/askCancel` and `admin/run`. */
export function createAskActionPort(transport: AdminTransport): AskActionPortAdapter {
  return {
    async review(proposal, words) {
      if (!transport.askReview) return { refused: "unavailable", error: en.failed };
      const answer = await transport.askReview({
        node: proposal.node,
        action: proposal.action,
        inputs: proposal.inputs,
        words,
      });
      if (!isAskReview(answer)) return answer;
      if (answer.risk === "read") return { refused: "read", error: en.failed };
      return {
        ticket: answer.ticket,
        target: answer.target,
        risk: answer.risk,
        stepUp: answer.stepUp,
        ...(answer.confirm && { confirm: answer.confirm }),
        ...(answer.pageInputs.length > 0 && { pageInputs: answer.pageInputs.map(input => input.field) }),
        ...(answer.undo && { undo: { action: answer.undo.action, node: answer.node, inputs: answer.undo.inputs } }),
      };
    },
    async execute(request, ticket, typed, proof) {
      const trimmed = typed?.trim();
      const asked: Request = {
        ...request,
        ask: { ticket: ticket.ticket, ...(trimmed ? { confirm: trimmed } : {}) },
      };
      const answer = await submit(transport, asked, proof);
      if (!needsStepUp(answer) && (answer.ok === false || answer.refused)) {
        throw Object.assign(new Error(answer.summary || en.failed), { refused: answer.refused });
      }
      return answer;
    },
    async cancel(ticket) {
      await transport.askCancel?.(ticket.ticket);
    },
  };
}

/** What the box may show after a confirmation: never a one-time value, never a secret. */
export interface AskOutcome { ok: boolean; summary: string; job?: string; refused?: string; undo?: AskReviewRequest }

/** Whether the confirm button may be pressed: the exact phrase typed, the required page inputs given, and the proof when step-up is asked for. */
export function askReady(review: AskReview, typed: string, pageValues: Inputs, proof?: string): boolean {
  const typedOk = review.confirm === null || typed.trim() === review.confirm.phrase;
  const pageOk = review.pageInputs.every(input => !input.required || (pageValues[input.field] !== undefined && pageValues[input.field] !== ""));
  return typedOk && pageOk && (proof === undefined || proof.length > 0);
}

/** The run exactly as reviewed: the proposal's inputs, plus only the page-only fields from the page's own controls. */
export function askRequest(proposal: AskReviewRequest, review: AskReview, typed: string, pageValues: Inputs): Request {
  const inputs: Inputs = { ...proposal.inputs };
  for (const { field } of review.pageInputs) {
    if (pageValues[field] !== undefined && pageValues[field] !== "") inputs[field] = pageValues[field];
  }
  return { node: review.node, action: review.action, inputs, ask: { ticket: review.ticket, ...(review.confirm && { confirm: typed.trim() }) } };
}

/** One confirmation attempt. `stepUp` means nothing ran and the page asks for the proof; `once` stays on the page. */
export async function confirmAsked(
  transport: AdminTransport, proposal: AskReviewRequest, review: AskReview, typed: string, pageValues: Inputs, proof: string | undefined, undoWords: string,
): Promise<{ stepUp: true } | { outcome: AskOutcome; once?: Record<string, string> }> {
  let result: Result | StepUpRequired;
  try {
    result = await submit(transport, askRequest(proposal, review, typed, pageValues), proof);
  } catch (error) {
    const refused = error instanceof Error ? (error as { refused?: unknown }).refused : undefined;
    if (typeof refused === "string" && refused.startsWith("ask_")) {
      return { outcome: { ok: false, refused, summary: (error as Error).message || en.failed } };
    }
    throw error;
  }
  if (needsStepUp(result)) return { stepUp: true };
  if (result.refused?.startsWith("ask_")) return { outcome: { ok: false, refused: result.refused, summary: result.summary } };
  const ok = result.ok !== false;
  const undo = ok && review.undo ? { node: review.node, action: review.undo.action, inputs: review.undo.inputs, words: undoWords } : undefined;
  return {
    outcome: { ok, summary: result.summary, ...(result.job && { job: result.job }), ...(undo && { undo }) },
    ...(result.once && { once: result.once }),
  };
}
