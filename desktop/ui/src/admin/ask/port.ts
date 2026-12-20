// The Ask Ragon box's two ports (spec ADMIN_UI section 18). The box renders; it never reaches an Admin
// route by itself. Answers come from the node-local answering path; a change runs only through the
// action port, and only from the page's trusted confirmation.
import type { AdminLocale } from "../../i18n";
import type { Area } from "../english";
import type { Inputs, Request, Result, StepUpRequired } from "../transport";

/** A place in Admin: an area, optionally a node and a stable control id (`<action>.<field>` or `<action>`). */
export interface AskTarget { area: Area; node?: string; control?: string; observedAt?: string }

/** A structured change the model suggests. It names ids only; the page supplies every label and effect. */
export interface AskProposal {
  action: string; node: string; inputs: Inputs;
  /** The answering path's review of this proposal (askAdmin `review.id`), passed to the action port as is. */
  review?: { id: string; expiresAt: string };
  /** For the page-offered undo: the spent ticket of the box action it reverses (askReview `undo`). */
  undoOf?: string;
}

/** One question and its reply, as the session keeps them (plain text only, secret-screened). */
export interface AskPair { words: string; reply: string }

/** What the answering path sees: ids of the visible page, never page text, form values or secrets. */
/**
 * The row the administrator selected on the page (spec rows that say "this group", "this account"): the row
 * control they last focused or pressed. `kind` names the list (anchors.ts `rowKinds`), `id` the object the row
 * stands for (its `data-ask-row`), `node` the node of a per-node row. Page text: an untrusted hint the node
 * resolves and re-checks; it never widens what the box may propose.
 */
export interface AskRow { kind: AskRowKind; id: string; node?: string }
export type AskRowKind = "account" | "invitation" | "group" | "removedAccount" | "tag" | "userKey" | "adminKey" | "node";

export interface AskContext {
  area: Area;
  node: string;
  nodeName: string;
  field?: string;
  row?: AskRow;
  locale: AdminLocale;
  pendingReview?: string;
  history: readonly AskPair[];
}

export type AskReply =
  /**
   * `target`: the answer's one page link (owner ruling 2026-12-19: answer, clarify and propose are the only kinds; there is
   * no navigate kind). The box renders it as a button under the words and never follows it by itself.
   * `dismiss`: the administrator asked to drop the pending review (spec row 59); nothing else ends it but a new proposal.
   */
  | { kind: "answer"; text: string; target?: AskTarget; evidence?: AskTarget[]; withheld?: boolean; dismiss?: boolean }
  | { kind: "proposal"; text?: string; proposal: AskProposal }
  | { kind: "question"; text: string; nodes?: string[]; evidence?: AskTarget[] }
  | { kind: "refusal"; text: string; target?: AskTarget }
  | { kind: "busy"; retryAfterMs?: number }
  | { kind: "down" }
  | { kind: "throttled"; retryAfterMs: number }
  | { kind: "tooLong"; limit: number };

export type ModelState = "ready" | "busy" | "down";

/**
 * One entry of the installed Admin reference (GET assistant/reference): a page, a control or an action.
 * `page` is where a control lives (`pages` when it sits on several); an action no page presents has none,
 * so it is never a destination.
 */
export interface AskReferenceEntry { id: string; page?: Area; pages?: Area[]; label: string; text?: string }

/** HOOK rel11-ask-ref: the node-local answering path. */
export interface AskAnswerPort {
  ask(question: string, context: AskContext, signal: AbortSignal): Promise<AskReply>;
  status?(): Promise<ModelState>;
  /** The installed reference, for local search; it works while the model is busy or down. */
  reference?(): Promise<AskReferenceEntry[]>;
}

/**
 * The primary's review of one proposal (rel11-ask-actions, operation `askReview`): it resolves the target,
 * the risk, the step-up rule and the phrase the administrator must type. Single use, short-lived.
 */
export interface AskTicket {
  ticket: string;
  /** Where it runs: `primary` for account changes, `fleet` with the members frozen at review. */
  target: { id: string; name: string; scope?: "node" | "fleet" | "primary"; members?: { id: string; name: string }[] };
  risk: "change" | "risky" | "danger";
  stepUp?: boolean;
  /** The exact text to type: the affected object, else the target node's name. */
  confirm?: { kind: "object" | "node"; phrase: string };
  /** Secret or file inputs the page's own masked controls collect at confirmation. */
  pageInputs?: string[];
  /** The page-supported inverse, offered after success as a new proposal. */
  undo?: AskProposal;
}

/**
 * HOOK rel11-ask-actions: the confirmed-action path. `review` asks the primary to vet a proposal;
 * `execute` runs it through the ordinary Admin operation with the ticket and the typed phrase, with the
 * same checks as a click, recording the origin "asked through the box" and the administrator's words.
 * Step-up as in ActionForm's `submit`: a proof is traded for a step-up token first.
 */
export interface AskActionPort {
  review(proposal: AskProposal, words: string): Promise<AskTicket | { refused: string }>;
  execute(request: Request, ticket: AskTicket, typed: string | undefined, proof?: string): Promise<Result | StepUpRequired>;
  cancel?(ticket: AskTicket, review?: string): Promise<void>;
  /** Ends the conversation's review of a card dismissed before it had a ticket: its id issues nothing later. */
  discard?(review: string, intent?: boolean): Promise<void>;
}

export interface AskPorts { answer: AskAnswerPort; actions?: AskActionPort }
