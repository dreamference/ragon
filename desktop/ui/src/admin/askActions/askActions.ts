// The trusted page's half of an action the Ask Ragon box asked for (ADMIN_UI §18.2; ADMIN_REST_API;
// owner rulings of 2026-12-16). The box only proposes; the primary reviews the proposal
// (`POST /api/admin/v1/assistant/reviews`) and answers with the target (including frozen fleet
// members, revisions, and fleet snapshot ID), the resolved risk and the phrase to type. The page
// shows that review, collects the typed confirmation, any secret or file in its own controls and
// the step-up, and executes exclusively through the generated v1 named operation with
// `Admin-Review`, a stable `Idempotency-Key`, `confirmPhrase` and target `confirm`. What goes back
// to the box never holds a one-time result, and cancellation waits for explicit server
// acknowledgement and reconciles only receipts bound to this review's submitted operation.
import { submit } from "../ActionForm";
import { en } from "../english";
import { ADMIN_ROUTES, type AdminRoute, type OperationId } from "../generated/routes";
import {
  isAskReview,
  needsStepUp,
  type Action,
  type AdminTransport,
  type AskCancelReceipt,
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

function newIdempotencyKey(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

const ticketKeys = new Map<string, string>();
/** Tickets whose confirmation may have reached the node without a definitive answer: they never read as "Nothing ran". */
const submittedTickets = new Set<string>();

function forgetTicket(ticket: string): void {
  ticketKeys.delete(ticket);
  submittedTickets.delete(ticket);
}

function keyForTicket(ticket: string): string {
  let existing = ticketKeys.get(ticket);
  if (!existing) {
    existing = newIdempotencyKey();
    if (ticketKeys.size > 128) {
      const oldest = ticketKeys.keys().next().value;
      if (oldest !== undefined) ticketKeys.delete(oldest);
    }
    ticketKeys.set(ticket, existing);
  }
  return existing;
}

function routeOf(action: string): AdminRoute | undefined {
  return Object.hasOwn(ADMIN_ROUTES, action) ? ADMIN_ROUTES[action as OperationId] : undefined;
}

function resolveConfirmTarget(review: AskReview, inputs: Inputs): string | undefined {
  if (review.action === "fleet.run" && review.target.snapshot) {
    return review.target.snapshot;
  }
  const route = routeOf(review.action);
  const destructive = review.risk === "danger" || route?.destructive === true;
  if (!destructive) return undefined;
  const chosen = route?.targetField ? inputs[route.targetField] : undefined;
  return typeof chosen === "string" && chosen.length > 0 ? chosen : review.target.id;
}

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
export interface AskActionProposal { action: string; node: string; inputs: Inputs; review?: { id: string; expiresAt: string }; undoOf?: string }

/** The primary's single-use review ticket as the box UI consumes it (matches `AskTicket` in `ask/port.ts`). */
export interface AskActionTicket {
  ticket: string;
  target: { id: string; name: string; scope?: "node" | "fleet" | "primary"; members?: AskFleetMember[]; snapshot?: string };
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
  cancel(ticket: Pick<AskActionTicket, "ticket">, review?: string): Promise<void>;
  discard(review: string, intent?: boolean): Promise<void>;
}

/** Connects the Ask box UI's `AskActionPort` to the primary's official v1 assistant review, cancel and named operations. */
export function createAskActionPort(transport: AdminTransport): AskActionPortAdapter {
  const reviewedFlows = new Map<string, { review: AskReview; idempotencyKey: string }>();
  return {
    async review(proposal, words) {
      if (!transport.askReview) return { refused: "unavailable", error: en.failed };
      const answer = await transport.askReview({
        node: proposal.node,
        action: proposal.action,
        inputs: proposal.inputs,
        words,
        ...(proposal.review && { review: proposal.review.id }),
        ...(proposal.undoOf && { undo: proposal.undoOf }),
      });
      if (!isAskReview(answer)) return answer;
      if (answer.risk === "read") return { refused: "read", error: en.failed };
      reviewedFlows.set(answer.ticket, { review: answer, idempotencyKey: newIdempotencyKey() });
      return {
        ticket: answer.ticket,
        target: answer.target,
        risk: answer.risk,
        stepUp: answer.stepUp,
        ...(answer.confirm && { confirm: answer.confirm }),
        ...(answer.pageInputs.length > 0 && { pageInputs: answer.pageInputs.map(input => input.field) }),
        ...(answer.undo && { undo: { action: answer.undo.action, node: answer.node, inputs: answer.undo.inputs, undoOf: answer.ticket } }),
      };
    },
    async execute(request, ticket, typed, proof) {
      const flow = reviewedFlows.get(ticket.ticket);
      const idempotencyKey = flow?.idempotencyKey ?? keyForTicket(ticket.ticket);
      const trimmed = typed?.trim();
      let asked: Request;
      if (flow) {
        if (request.action !== flow.review.action || (request.node !== flow.review.node && request.node !== flow.review.target.id)) {
          throw Object.assign(new Error(en.failed), { refused: "ask_mismatch" });
        }
        asked = askRequest(
          { node: flow.review.node, action: flow.review.action, inputs: request.inputs, words: "" },
          flow.review,
          trimmed ?? "",
          request.inputs,
          idempotencyKey,
        );
      } else {
        asked = {
          ...request,
          ask: {
            ticket: ticket.ticket,
            idempotencyKey,
            ...(trimmed ? { confirm: trimmed } : {}),
          },
        };
      }
      const answer = await submit(transport, asked, proof);
      if (!needsStepUp(answer) && (answer.ok === false || answer.refused)) {
        throw Object.assign(new Error(answer.summary || en.failed), { refused: answer.refused });
      }
      return answer;
    },
    async cancel(ticket, review) {
      if (!transport.askCancel) {
        throw Object.assign(new Error(en.failed), { state: "unavailable" });
      }
      const ack = await transport.askCancel(review ? { ticket: ticket.ticket, review, intent: true } : ticket.ticket);
      if (!ack || ack.cancelled !== true) {
        throw Object.assign(new Error(en.failed), { state: ack?.state ?? "unknown", receipt: ack?.receipt });
      }
      reviewedFlows.delete(ticket.ticket);
      ticketKeys.delete(ticket.ticket);
    },
    // A review already ended (a later answer replaced it) answers "unknown": either way its id is spent.
    async discard(review, intent) {
      if (!transport.askCancel) {
        throw Object.assign(new Error(en.failed), { state: "unavailable" });
      }
      const ack = await transport.askCancel(intent ? { review, intent } : { review });
      if (!ack || (ack.cancelled !== true && ack.state !== "unknown")) {
        throw Object.assign(new Error(en.failed), { state: ack?.state ?? "unknown" });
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
      return given instanceof File && validUploadFile(declared, given);
    }
    return true;
  });
  return typedOk && pageOk && (proof === undefined || proof.length > 0);
}

/** The run as reviewed: routed to `review.target.id` with server-reviewed inputs, page-only controls, and target confirmation. */
export function askRequest(
  _proposal: AskReviewRequest,
  review: AskReview,
  typed: string,
  pageValues: Inputs,
  idempotencyKey?: string,
): Request {
  const inputs: Inputs = reviewedInputs(review);
  for (const { field } of review.pageInputs) {
    if (pageValues[field] !== undefined && pageValues[field] !== "") inputs[field] = pageValues[field];
  }
  const confirmTarget = resolveConfirmTarget(review, inputs);
  return {
    node: review.target.id,
    action: review.action,
    inputs,
    ask: {
      ticket: review.ticket,
      ...(review.confirm && { confirm: typed.trim() }),
      ...(idempotencyKey && { idempotencyKey }),
      ...(confirmTarget && { confirmTarget }),
    },
  };
}

async function boundAskReceiptId(ticket: string, idempotencyKey: string): Promise<string> {
  const bytes = new TextEncoder().encode(`ask-receipt-v1:${ticket}:${idempotencyKey}`);
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  return Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("");
}

function auditSearchWindow(): { from: string; to: string } {
  const now = Date.now();
  const dayMs = 24 * 60 * 60 * 1000;
  return {
    from: new Date(now - dayMs).toISOString().slice(0, 10),
    to: new Date(now + dayMs).toISOString().slice(0, 10),
  };
}

type ReconciledResolution = { pending: true; note: string; job?: string } | { outcome: AskOutcome };

async function reconcileBoundJob(
  transport: AdminTransport,
  review: AskReview,
  jobId: string,
  actionLabel: string,
  mode: "cancel" | "confirm",
): Promise<ReconciledResolution> {
  let state: string | null = null;
  let summary: string | undefined;
  let errorText: string | undefined;

  if (transport.operationStatus) {
    const op = await transport.operationStatus(review.target.id, jobId).catch(() => null);
    if (op) {
      state = op.state;
      summary = op.summary;
      errorText = op.error;
    }
  } else if (transport.jobStatus) {
    const status = await transport.jobStatus(jobId).catch(() => null);
    if (status) {
      state = status.state;
      const rawErr = (status as { error?: unknown }).error;
      if (typeof rawErr === "string" && rawErr.length > 0) errorText = rawErr;
    }
  } else {
    const nodes = review.target.id === review.node ? [review.target.id] : [review.target.id, review.node];
    for (const nodeId of nodes) {
      const exact = transport.jobs(nodeId).find(job => job.id === jobId);
      if (exact) {
        state = exact.state;
        break;
      }
    }
  }

  if (state === "succeeded" || state === "done") {
    return { outcome: { ok: true, job: jobId, summary: summary || t.alreadyCompleted(actionLabel) } };
  }
  if (state === "failed" || state === "interrupted") {
    return { outcome: { ok: false, job: jobId, summary: errorText || en.failed } };
  }
  if (state === "cancelled") {
    return { outcome: { ok: false, cancelled: true, job: jobId, summary: t.cancelled } };
  }
  if (state === "queued" || state === "running" || state === "cancelling") {
    if (mode === "confirm") {
      return { outcome: { ok: true, job: jobId, summary: en.started } };
    }
    return { pending: true, job: jobId, note: t.reconciledJob(actionLabel, jobId) };
  }
  return { pending: true, note: t.outcomeUnconfirmed };
}

async function outcomeFromCancelReceipt(
  transport: AdminTransport,
  review: AskReview,
  receipt: AskCancelReceipt,
  actionLabel: string,
  mode: "cancel" | "confirm",
  expectedKey?: string,
): Promise<ReconciledResolution | null> {
  if (expectedKey) {
    if (receipt.idempotencyKey !== expectedKey) return null;
    if (receipt.receiptId) {
      const expectedBound = await boundAskReceiptId(review.ticket, expectedKey);
      if (receipt.receiptId !== expectedBound) return null;
    }
  }
  if (receipt.state === "running") {
    return { pending: true, note: t.cannotCancelRunning };
  }
  if (receipt.state === "failed") {
    return { outcome: { ok: false, summary: receipt.summary || en.failed } };
  }
  if (receipt.state === "succeeded") {
    return { outcome: { ok: true, summary: receipt.summary || t.alreadyCompleted(actionLabel) } };
  }
  if (receipt.state === "job" && typeof receipt.job === "string" && receipt.job.length > 0) {
    return reconcileBoundJob(transport, review, receipt.job, actionLabel, mode);
  }
  return null;
}

async function reconcileAuditResolution(
  transport: AdminTransport,
  review: AskReview,
  actionLabel: string,
  mode: "cancel" | "confirm",
  submittedIdempotencyKey?: string,
): Promise<ReconciledResolution | null> {
  if (!submittedIdempotencyKey) return null;
  const expectedReceiptId = await boundAskReceiptId(review.ticket, submittedIdempotencyKey);
  try {
    const window = auditSearchWindow();
    const fields = await transport.read(review.target.id, "audit.search", {
      action: review.action,
      from: window.from,
      to: window.to,
      result: "any",
    });
    if (fields && typeof fields === "object") {
      const record = fields as Record<string, unknown>;
      const list = Array.isArray(record.events)
        ? record.events
        : Array.isArray(record.items)
          ? record.items
          : Array.isArray(record.lines)
            ? record.lines
            : [];
      const matched = list.find(item => {
        if (!item || typeof item !== "object") return false;
        const line = item as Record<string, unknown>;
        if (typeof line.result === "string" && line.result.startsWith("refused:")) return false;
        return (
          line.receiptId === expectedReceiptId &&
          line.action === review.action &&
          (line.origin === "asked through the box" || line.origin === undefined)
        );
      }) as Record<string, unknown> | undefined;
      if (matched) {
        if (typeof matched.job === "string" && matched.job.length > 0) {
          return reconcileBoundJob(transport, review, matched.job, actionLabel, mode);
        }
        if (matched.result === "ok" || matched.result === "replayed") {
          return { outcome: { ok: true, summary: t.alreadyCompleted(actionLabel) } };
        }
        if (matched.result === "failed") {
          return { outcome: { ok: false, summary: en.failed } };
        }
      }
    }
  } catch {
    // Audit read may be unavailable on an unreachable target; keep unproved outcomes pending.
  }
  return null;
}

/** Reconciles a terminal operation strictly by the server-bound `(review.ticket, submittedIdempotencyKey)` receipt digest. */
export async function reconcileAskedReceipt(
  transport: AdminTransport,
  review: AskReview,
  actionLabel = review.action,
  submittedIdempotencyKey?: string,
): Promise<AskOutcome | null> {
  const res = await reconcileAuditResolution(transport, review, actionLabel, "cancel", submittedIdempotencyKey);
  return res && "outcome" in res ? res.outcome : null;
}

/** Resolves cancellation only after server acknowledgement and bound receipt verification; keeps nonterminal/unknown outcomes pending. */
export async function cancelAsked(
  transport: AdminTransport,
  review: AskReview,
  actionLabel = review.action,
  submittedIdempotencyKey?: string,
): Promise<ReconciledResolution> {
  if (!transport.askCancel) {
    return { pending: true, note: en.failed };
  }
  let ack: Awaited<ReturnType<NonNullable<AdminTransport["askCancel"]>>>;
  try {
    ack = await transport.askCancel(review.ticket);
  } catch {
    const reconciled = await reconcileAuditResolution(transport, review, actionLabel, "cancel", submittedIdempotencyKey);
    if (reconciled) return reconciled;
    return { pending: true, note: en.failed };
  }
  if (ack && ack.cancelled === true) {
    forgetTicket(review.ticket);
    return { outcome: { ok: false, cancelled: true, summary: t.cancelled } };
  }
  if (ack && ack.state === "running") {
    return { pending: true, note: t.cannotCancelRunning };
  }
  if (ack?.receipt) {
    const fromReceipt = await outcomeFromCancelReceipt(transport, review, ack.receipt, actionLabel, "cancel", submittedIdempotencyKey);
    if (fromReceipt) return fromReceipt;
  }
  const reconciled = await reconcileAuditResolution(transport, review, actionLabel, "cancel", submittedIdempotencyKey);
  if (reconciled) return reconciled;
  // A key that may have reached the node (a lost acknowledgement, then a restart lost the ticket) never reads as "Nothing ran".
  if ((ack && ack.state === "used") || submittedIdempotencyKey || submittedTickets.has(review.ticket)) {
    return { pending: true, note: t.outcomeUnconfirmed };
  }
  return { outcome: { ok: false, refused: "ask_unknown", summary: t.reviewExpired } };
}

/** A refusal that says the review was used (or, after a submission that may have run, that it is gone): never terminal by itself. */
function refusalMayHaveRun(refused: string, resubmission: boolean): boolean {
  return refused === "ask_replay" || (resubmission && refused === "ask_unknown");
}

/** Settles a confirmation whose earlier submission may have run: a bound receipt or audit row decides, otherwise it stays pending. */
async function settleSubmitted(
  transport: AdminTransport,
  review: AskReview,
  actionLabel: string,
  key: string,
): Promise<ReconciledResolution> {
  if (transport.askCancel) {
    const ack = await transport.askCancel(review.ticket).catch(() => null);
    if (ack?.state === "running") return { pending: true, note: t.cannotCancelRunning };
    if (ack?.receipt) {
      const fromReceipt = await outcomeFromCancelReceipt(transport, review, ack.receipt, actionLabel, "confirm", key);
      if (fromReceipt) return fromReceipt;
    }
  }
  const reconciled = await reconcileAuditResolution(transport, review, actionLabel, "confirm", key);
  if (reconciled) return reconciled;
  return { pending: true, note: t.outcomeUnconfirmed };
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
  idempotencyKey?: string,
  resubmission = false,
): Promise<{ stepUp: true } | { pending: true; note: string; job?: string } | { outcome: AskOutcome; once?: Record<string, string> }> {
  const key = idempotencyKey ?? keyForTicket(review.ticket);
  let result: Result | StepUpRequired;
  try {
    result = await submit(transport, askRequest(proposal, review, typed, pageValues, key), proof);
  } catch (error) {
    const refused = error instanceof Error ? (error as { refused?: unknown }).refused : undefined;
    if (typeof refused === "string" && refusalMayHaveRun(refused, resubmission)) {
      return settleSubmitted(transport, review, actionLabel, key);
    }
    if (typeof refused === "string" && refused.startsWith("ask_")) {
      return { outcome: { ok: false, refused, summary: (error as Error).message || en.failed } };
    }
    if (transport.askCancel) {
      const ack = await transport.askCancel(review.ticket).catch(() => null);
      if (ack?.state === "running") throw error;
      // The node dismissed the unused review: this submission was never spent, so nothing ran and nothing will.
      if (ack?.cancelled === true) {
        forgetTicket(review.ticket);
        return { outcome: { ok: false, cancelled: true, summary: t.cancelled } };
      }
      if (ack?.receipt) {
        const fromReceipt = await outcomeFromCancelReceipt(transport, review, ack.receipt, actionLabel, "confirm", key);
        if (fromReceipt) {
          if ("outcome" in fromReceipt) return fromReceipt;
          throw error;
        }
      }
    }
    const reconciled = await reconcileAuditResolution(transport, review, actionLabel, "confirm", key);
    if (reconciled && "outcome" in reconciled) return reconciled;
    throw error;
  }
  if (needsStepUp(result)) return { stepUp: true };
  if (result.refused && refusalMayHaveRun(result.refused, resubmission)) {
    return settleSubmitted(transport, review, actionLabel, key);
  }
  forgetTicket(review.ticket);
  if (result.refused?.startsWith("ask_")) return { outcome: { ok: false, refused: result.refused, summary: result.summary } };
  const ok = result.ok !== false;
  const undo = ok && review.undo ? { node: review.node, action: review.undo.action, inputs: review.undo.inputs, words: undoWords, undo: review.ticket } : undefined;
  return {
    outcome: { ok, summary: result.summary, ...(result.job && { job: result.job }), ...(undo && { undo }) },
    ...(result.once && { once: result.once }),
  };
}

export type AskConfirmPhase = "idle" | "submitting" | "cancelling" | "done";

/** Stateful async coordinator for `AskConfirm`: keeps one stable `Idempotency-Key` across retries and gates dismissal until acknowledged. */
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
  // One key per ticket, and the "may have run" mark per ticket: a remounted card for the same review
  // retries the same request and never reports a submitted run as "Nothing ran".
  const ticket = options.review.ticket;
  const idempotencyKey = keyForTicket(ticket);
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
      const resubmission = submittedTickets.has(ticket);
      submittedTickets.add(ticket);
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
          idempotencyKey,
          resubmission,
        );
        if ("stepUp" in answer) {
          // Nothing ran on this attempt; an earlier attempt that may have run keeps its mark.
          if (!resubmission) submittedTickets.delete(ticket);
          options.onStepUp?.();
          setPhase("idle");
          return;
        }
        if ("pending" in answer) {
          if (answer.job) options.openJob(answer.job);
          options.onNote?.(answer.note);
          setPhase("idle");
          return;
        }
        if (answer.outcome.refused === "ask_confirm") {
          if (!resubmission) submittedTickets.delete(ticket);
          options.onNote?.(answer.outcome.summary);
          setPhase("idle");
          return;
        }
        submittedTickets.delete(ticket);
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
      const resolution = await cancelAsked(
        options.transport,
        options.review,
        options.actionLabel,
        submittedTickets.has(ticket) ? idempotencyKey : undefined,
      );
      if ("pending" in resolution) {
        if (resolution.job) options.openJob(resolution.job);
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
