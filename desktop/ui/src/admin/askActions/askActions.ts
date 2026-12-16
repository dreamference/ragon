// The trusted page's half of an action the Ask Ragon box asked for (ADMIN_UI §18.2, owner rulings of
// 2026-12-16). The box only proposes; the primary reviews the proposal (`POST /api/admin/v1/assistant/reviews`)
// and answers with the target (including frozen fleet members and revisions), the resolved risk and the
// phrase to type. The page shows that review, collects the typed confirmation, any secret or file in its
// own controls and the step-up, and only then sends the ordinary `admin/run` with the review's ticket.
// What goes back to the box never holds a one-time result, and cancellation waits for server acknowledgement
// and reconciles receipts before reporting any outcome.
import { submit } from "../ActionForm";
import { en } from "../english";
import {
  isAskReview,
  needsStepUp,
  type Action,
  type AdminTransport,
  type AskFleetMember,
  type AskReview,
  type AskReviewRequest,
  type Inputs,
  type Request,
  type Result,
  type StepUpRequired,
} from "../transport";
import { askActionsText as t } from "./english";

const UPLOAD_SPEC_RE = /^upload:([^:]+):(\d+)\??$/;
const CONTROL_CHAR_RE = /[\u0000-\u001f\u007f]/;

/** Validates a browser `File` against a catalogue `upload:<kind>:<bytes>` declaration (`policy.rs`). */
export function validUploadFile(declaredKind: string, file: File): boolean {
  const match = UPLOAD_SPEC_RE.exec(declaredKind);
  if (!match) return false;
  const maxBytes = Number(match[2]);
  const length = [...file.name].length;
  if (
    length < 1 ||
    length > 256 ||
    CONTROL_CHAR_RE.test(file.name) ||
    file.name.includes("/") ||
    file.name.includes("\\") ||
    file.name === "." ||
    file.name === ".."
  ) {
    return false;
  }
  return Number.isInteger(file.size) && file.size >= 0 && file.size <= maxBytes;
}

/** A structured proposal from the box (matches `AskProposal` in `ask/port.ts`). */
export interface AskActionProposal { action: string; node: string; inputs: Inputs }

/** The primary's single-use review ticket as the box UI consumes it (matches `AskTicket` in `ask/port.ts`). */
export interface AskActionTicket {
  ticket: string;
  target: { id: string; name: string; scope?: "node" | "fleet" | "primary"; members?: AskFleetMember[] };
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

/** Connects the Ask box UI's `AskActionPort` to the primary's assistant review, cancel and run endpoints. */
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
      if (!transport.askCancel) return;
      const ack = await transport.askCancel(ticket.ticket);
      if (!ack.cancelled && (ack.state === "used" || ack.state === "running")) {
        throw Object.assign(new Error(en.failed), { state: ack.state });
      }
    },
  };
}

/** What the box may show after a confirmation: never a one-time value, never a secret. */
export interface AskOutcome {
  ok: boolean;
  summary: string;
  cancelled?: true;
  job?: string;
  refused?: string;
  undo?: AskReviewRequest;
}

/** The server-reviewed inputs as typed `Inputs` (never trusting unreviewed proposal fields). */
export function reviewedInputs(review: AskReview): Inputs {
  const pageOnly = new Set(review.pageInputs.map(input => input.field));
  const out: Inputs = {};
  for (const [key, value] of Object.entries(review.inputs)) {
    if (pageOnly.has(key)) continue;
    if (typeof value === "string" || typeof value === "boolean" || typeof value === "number") {
      out[key] = value;
    } else if (Array.isArray(value) && value.every(item => typeof item === "string")) {
      out[key] = [...value];
    } else if (value !== null && typeof value === "object") {
      out[key] = value as unknown as Inputs[string];
    }
  }
  return out;
}

/** Display label of the server-reviewed target (frozen member list for fleet scope). */
export function askTargetLabel(review: AskReview): string {
  if (review.target.scope === "fleet" && review.target.members && review.target.members.length > 0) {
    return review.target.members.map(member => member.name).join(", ");
  }
  return review.target.name;
}

/** Effect line computed strictly from the server-reviewed target and server-reviewed inputs. */
export function askEffectText(review: AskReview, action: Action, transport?: AdminTransport): string {
  const targetLabel = askTargetLabel(review);
  const inputs = reviewedInputs(review);
  if (review.action === "fleet.run" && typeof review.inputs.action === "string" && transport) {
    const inner = transport.catalogue(review.node).find(entry => entry.id === review.inputs.action);
    if (inner && review.inputs.inputs && typeof review.inputs.inputs === "object") {
      return inner.effect(targetLabel, review.inputs.inputs as Inputs);
    }
  }
  return action.effect(targetLabel, inputs);
}

/** Whether the confirm button may be pressed: the exact phrase typed, valid required page inputs given, and the proof when step-up is asked for. */
export function askReady(
  review: AskReview,
  typed: string,
  pageValues: Inputs,
  proof?: string,
  actionInputs?: Action["inputs"],
): boolean {
  const typedOk = review.confirm === null || typed.trim() === review.confirm.phrase;
  const pageOk = review.pageInputs.every(input => {
    const given = pageValues[input.field];
    if (given === undefined || given === "") return !input.required;
    const declared = actionInputs?.[input.field]?.kind;
    if (typeof declared === "string" && declared.startsWith("upload:")) {
      return typeof given === "object" && !Array.isArray(given) && validUploadFile(declared, given);
    }
    return true;
  });
  return typedOk && pageOk && (proof === undefined || proof.length > 0);
}

/** The run exactly as reviewed: the server-reviewed inputs, plus only the page-only fields from the page's own controls. */
export function askRequest(_proposal: AskReviewRequest, review: AskReview, typed: string, pageValues: Inputs): Request {
  const inputs: Inputs = reviewedInputs(review);
  for (const { field } of review.pageInputs) {
    if (pageValues[field] !== undefined && pageValues[field] !== "") inputs[field] = pageValues[field];
  }
  return {
    node: review.node,
    action: review.action,
    inputs,
    ask: { ticket: review.ticket, ...(review.confirm && { confirm: typed.trim() }) },
  };
}

/** Checks Jobs and Audit on the target node to reconcile an operation whose acknowledgement was lost or raced with Cancel. */
export async function reconcileAskedReceipt(
  transport: AdminTransport,
  review: AskReview,
  actionLabel = review.action,
): Promise<AskOutcome | null> {
  const nodes = review.target.id === review.node ? [review.target.id] : [review.target.id, review.node];
  for (const nodeId of nodes) {
    const matching = transport.jobs(nodeId).find(job => job.label === review.action);
    if (matching) {
      if (transport.jobStatus) {
        await transport.jobStatus(matching.id).catch(() => null);
      }
      return { ok: true, job: matching.id, summary: t.reconciledJob(actionLabel, matching.id) };
    }
  }
  try {
    const fields = await transport.read(review.target.id, "audit.search", {});
    if (fields && typeof fields === "object") {
      const record = fields as Record<string, unknown>;
      const entries = Array.isArray(record.entries)
        ? record.entries
        : Array.isArray(record.items)
          ? record.items
          : Array.isArray(record.rows)
            ? record.rows
            : [];
      const hit = entries.find(entry => {
        if (!entry || typeof entry !== "object") return false;
        const line = entry as Record<string, unknown>;
        return line.action === review.action && line.origin === "asked through the box" && line.result === "ok";
      }) as Record<string, unknown> | undefined;
      if (hit) {
        const job = typeof hit.job === "string" && hit.job ? hit.job : undefined;
        return {
          ok: true,
          summary: job ? t.reconciledJob(actionLabel, job) : t.alreadyCompleted(actionLabel),
          ...(job && { job }),
        };
      }
    }
  } catch {
    // Audit read may be unavailable on stand-in transports; fall through to the cancel state.
  }
  return null;
}

/** Awaits the server's cancel acknowledgement and reconciles receipts before reporting any outcome. */
export async function cancelAsked(
  transport: AdminTransport,
  review: AskReview,
  actionLabel = review.action,
): Promise<{ pending: true; note: string } | { outcome: AskOutcome }> {
  if (!transport.askCancel) {
    return { outcome: { ok: false, cancelled: true, summary: t.cancelled } };
  }
  let ack: Awaited<ReturnType<NonNullable<AdminTransport["askCancel"]>>>;
  try {
    ack = await transport.askCancel(review.ticket);
  } catch {
    const reconciled = await reconcileAskedReceipt(transport, review, actionLabel);
    if (reconciled) return { outcome: reconciled };
    return { pending: true, note: en.failed };
  }
  if (ack && ack.cancelled === true) {
    return { outcome: { ok: false, cancelled: true, summary: t.cancelled } };
  }
  if (ack && ack.state === "running") {
    return { pending: true, note: t.cannotCancelRunning };
  }
  const reconciled = await reconcileAskedReceipt(transport, review, actionLabel);
  if (reconciled) return { outcome: reconciled };
  if (ack && ack.state === "used") {
    return { outcome: { ok: true, summary: t.alreadyCompleted(actionLabel) } };
  }
  return { outcome: { ok: false, refused: "ask_unknown", summary: t.reviewExpired } };
}

/** One confirmation attempt. `stepUp` means nothing ran and the page asks for the proof; `once` stays on the page. */
export async function confirmAsked(
  transport: AdminTransport,
  proposal: AskReviewRequest,
  review: AskReview,
  typed: string,
  pageValues: Inputs,
  proof: string | undefined,
  undoWords: string,
  actionLabel = review.action,
): Promise<{ stepUp: true } | { outcome: AskOutcome; once?: Record<string, string> }> {
  let result: Result | StepUpRequired;
  try {
    result = await submit(transport, askRequest(proposal, review, typed, pageValues), proof);
  } catch (error) {
    const refused = error instanceof Error ? (error as { refused?: unknown }).refused : undefined;
    if (typeof refused === "string" && refused.startsWith("ask_")) {
      return { outcome: { ok: false, refused, summary: (error as Error).message || en.failed } };
    }
    const reconciled = await reconcileAskedReceipt(transport, review, actionLabel);
    if (reconciled) return { outcome: reconciled };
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

export type AskConfirmPhase = "idle" | "submitting" | "cancelling" | "done";

/** Stateful async coordinator for `AskConfirm`: prevents dismissal while submission is unresolved and keeps cancel pending until acknowledged. */
export function createAskConfirmFlow(options: {
  transport: AdminTransport;
  proposal: AskReviewRequest;
  review: AskReview;
  actionLabel: string;
  openJob(id: string): void;
  done(outcome: AskOutcome): void;
  onStepUp?(): void;
  onOnce?(values: Record<string, string>, outcome: AskOutcome): void;
  onNote?(note: string): void;
  onPhase?(phase: AskConfirmPhase): void;
}) {
  let phase: AskConfirmPhase = "idle";
  const setPhase = (next: AskConfirmPhase) => {
    phase = next;
    options.onPhase?.(next);
  };
  return {
    get phase() {
      return phase;
    },
    async confirm(typed: string, values: Inputs, proof?: string): Promise<void> {
      if (phase !== "idle") return;
      setPhase("submitting");
      try {
        const answer = await confirmAsked(
          options.transport,
          options.proposal,
          options.review,
          typed,
          values,
          proof,
          t.undoWords(options.actionLabel),
          options.actionLabel,
        );
        if ("stepUp" in answer) {
          options.onStepUp?.();
          setPhase("idle");
          return;
        }
        if (answer.outcome.refused === "ask_confirm") {
          options.onNote?.(answer.outcome.summary);
          setPhase("idle");
          return;
        }
        if (answer.outcome.job) options.openJob(answer.outcome.job);
        setPhase("done");
        if (answer.once && options.onOnce) options.onOnce(answer.once, answer.outcome);
        else options.done(answer.outcome);
      } catch {
        options.onNote?.(en.failed);
        setPhase("idle");
      }
    },
    async cancel(): Promise<boolean> {
      if (phase !== "idle") return false;
      setPhase("cancelling");
      const resolution = await cancelAsked(options.transport, options.review, options.actionLabel);
      if ("pending" in resolution) {
        options.onNote?.(resolution.note);
        setPhase("idle");
        return false;
      }
      if (resolution.outcome.job) options.openJob(resolution.outcome.job);
      setPhase("done");
      options.done(resolution.outcome);
      return true;
    },
  };
}
