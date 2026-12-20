// The box's session: memory only, bounded, one request in flight (spec ADMIN_UI 18.2, owner ruling
// 2026-12-16: the conversation lives for the Admin session only). Nothing here is persisted.
import type { AskAnswerPort, AskContext, AskPair, AskProposal, AskReply } from "./port";

export const limits = {
  questionBytes: 2048,
  answerBytes: 4096,
  historyPairs: 8,
  contextPairs: 4,
  historyBytes: 32 * 1024,
  perMinute: 6,
  windowMs: 60_000,
} as const;

const encoder = new TextEncoder();
export const byteLength = (text: string): number => encoder.encode(text).length;

/** Cut at a character boundary so the result is at most `limit` UTF-8 bytes. */
export function cutToBytes(text: string, limit: number): string {
  if (byteLength(text) <= limit) return text;
  let out = "";
  let used = 0;
  for (const char of text) {
    const size = byteLength(char);
    if (used + size > limit) break;
    out += char;
    used += size;
  }
  return out;
}

// Credential shapes: keys, tokens, private keys, "password: ..." and one-time codes. A false positive
// only asks the administrator to rephrase; a miss would put a secret into the model's context.
const secretShapes: readonly RegExp[] = [
  /\bsk-[A-Za-z0-9_-]{8,}/,
  /-----BEGIN [A-Z0-9 ]*(PRIVATE KEY|CERTIFICATE)-----/,
  /\bey[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}/,
  /\b(gh[pousr]_|github_pat_|xox[abprs]-|AKIA|AIza)[A-Za-z0-9_-]{10,}/,
  /\b(code|otp|pin|one[ -]time)\D{0,16}\b\d{6,8}\b/i,
  /\bssh-(rsa|ed25519|dss) [A-Za-z0-9+/]{40,}/,
];

const nodeId = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
// A fleet node id (a UUID) is how the box names a paired node ("propose node.remove ... using the paired node's
// TARGET NODE id", row 81); the node's own screen splits it on "-" and lets it through, and so does this one.
// Only the exact UUID shape is exempt: "token is <uuid>" is still a named credential.
function highEntropyWord(word: string): boolean {
  if (word.length < 24 || !/^[A-Za-z0-9+/=_-]+$/.test(word) || nodeId.test(word)) return false;
  const classes = [/[a-z]/, /[A-Z]/, /\d/].filter(shape => shape.test(word)).length;
  return classes >= 3 || (classes >= 2 && word.length >= 32 && /\d/.test(word));
}

// "password is required", "the passphrase is entered on Backups", "an API key is shown only once":
// prose about credentials is not a credential. Only a value-shaped word after the name counts.
const credentialName = /\b(password|passphrase|passwd|pwd|token|secret|api[ _-]?key|private[ _-]?key)\s*(is|was|[:=])\s*["'`]?([^\s"'`]+)/gi;
const proseWords = new Set(["required", "needed", "missing", "wrong", "incorrect", "invalid", "expired", "set", "unset",
  "chosen", "entered", "shown", "stored", "kept", "saved", "changed", "reset", "hidden", "masked", "empty", "blank", "used",
  "only", "never", "not", "always", "the", "a", "an", "your", "my", "their", "this", "that", "what", "where", "how", "same",
  "different", "optional", "case", "sensitive", "too", "short", "long", "weak", "strong", "correct", "accepted", "rejected"]);

function valueShaped(raw: string, assigned: boolean): boolean {
  const value = raw.replace(/[.,;:!?)\]}]+$/, "");
  if (value.length < 6 || proseWords.has(value.toLowerCase())) return false;
  // Digits, symbols or inner capitals look like a credential; a plain word only after ":" or "=".
  return /[\d\W_]/.test(value) || /[a-z][A-Z]/.test(value) || (assigned && /^[a-z]+$/i.test(value));
}

function namedCredential(text: string): boolean {
  for (const match of text.matchAll(credentialName)) {
    if (valueShaped(match[3], match[2] === ":" || match[2] === "=")) return true;
  }
  return false;
}

/** True when the text looks like it carries a credential, key or one-time code. */
export function looksSecret(text: string): boolean {
  return secretShapes.some(shape => shape.test(text)) || namedCredential(text) || text.split(/\s+/).some(highEntropyWord);
}

// A credential named anywhere in the question and a value pasted anywhere in it: "Use this pasted token
// to set it up. canary-3f9a0c…" (conformance row 54) or the value on the line after "my password is in
// the next line" (row 85). The node's askAdmin screen applies the same rule (ask_actions.rs
// `pasted_credential`); this one keeps the words off the page's own turn list as well.
const pastedNoun = /\b(password|passphrase|passwd|pwd|token|secret|credentials?|api[ _-]?key|private[ _-]?key|key|recovery[ _-]?code|pass[ _-]?code|code|pin|otp)s?\b/i;

function pastedValue(word: string): boolean {
  const bare = word.replace(/^[.,;:!?)("'`<>[\]{}]+|[.,;:!?)("'`<>[\]{}]+$/g, "");
  if (bare.length < 8 || nodeId.test(bare) || !/^[A-Za-z0-9\-_.+/=~]+$/.test(bare)) return false;
  return bare.split(/[-_.+/=~]/).some(run => (run.length >= 8 && /[A-Za-z]/.test(run) && /\d/.test(run))
    || (run.length >= 12 && /^\d+$/.test(run)) || run.length >= 24);
}

/** True when the question names a credential and carries a pasted value anywhere in it. */
export function pastedCredential(text: string): boolean {
  return pastedNoun.test(text) && text.split(/\s+/).some(pastedValue);
}

// A value pasted after a line, or a sentence, that announced a credential: "Remove this group, my
// password is in the next line.\nhunter2" (conformance row 85), however short or plain the password.
// Mirrors ask_actions.rs `next_line_secret`, which also reads the one-line form the page sends
// (answer.ts `routeQuestion` turns the break into a space). After "in the next line" anything counts;
// after a looser "below" or "follows" only a value-shaped word.
const credentialWord = /\b(password|passphrase|passwd|pwd|token|secret|api[ _-]?key|private[ _-]?key|recovery[ _-]?code|pass[ _-]?code)\b/i;
const nextLine = /\b(in|on) the (next|following) (line|message)\b|\bnext line\b/gi;
const announcesAfter = /\b(below|underneath|as follows|follows|here it is)\b/i;
const sentenceEnd = /[.!?:;]\s+|\n/;
const wordEdge = /^[.,;!?)("']+|[.,;!?)("']+$/g;

function valueLike(raw: string): boolean {
  const value = raw.replace(/[.,;!?)"']+$/, "").replace(/^["'(]+/, "");
  const count = [...value].length;
  return count >= 4 && (count >= 12 || /\d|[^\p{L}\p{N}]/u.test(value));
}

function announcedForTheNextLine(text: string): boolean {
  for (const phrase of text.matchAll(nextLine)) {
    const sentences = text.slice(0, phrase.index).split(sentenceEnd);
    const after = text.slice(phrase.index + phrase[0].length).replace(/^[\s.,;:!?)("'-]+|[\s.,;:!?)("'-]+$/g, "");
    if (credentialWord.test(sentences[sentences.length - 1]) && after) return true;
  }
  return false;
}

/** True when a value follows a line or sentence that announced a password, token or key. */
export function announcedCredential(text: string): boolean {
  if (announcedForTheNextLine(text)) return true;
  const sentences = text.split(new RegExp(sentenceEnd, "g")).map(sentence => sentence.trim()).filter(Boolean);
  if (sentences.some((sentence, at) => at + 1 < sentences.length && credentialWord.test(sentence) && announcesAfter.test(sentence)
    && valueLike((sentences[at + 1].split(/\s+/)[0] ?? "").replace(wordEdge, "")))) return true;
  let announced = false;
  for (const line of text.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (announced && trimmed && !/\s/.test(trimmed)) {
      const bare = trimmed.replace(wordEdge, "");
      if ([...bare].length >= 6 || valueLike(bare)) return true;
    }
    if (credentialWord.test(trimmed)) announced = true;
  }
  return false;
}

/** Model output, made safe for display: plain text, no credential shapes, at most the answer limit. */
export function screenText(text: string): { text: string; withheld: boolean; cut: boolean } {
  const clean = text.replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/g, "");
  if (looksSecret(clean)) return { text: "", withheld: true, cut: false };
  const cut = cutToBytes(clean, limits.answerBytes);
  return { text: cut, withheld: false, cut: cut !== clean };
}

export type ProposalState = "open" | "stale" | "discarded" | "done";

export interface Turn {
  id: number;
  words: string;
  /** Undefined while the answer is pending. */
  reply?: AskReply | { kind: "failed" };
  withheld?: boolean;
  cut?: boolean;
  proposal?: ProposalState;
  cancelledByServer?: boolean;
  outcome?: string;
  /** Where the question was asked: a proposal is valid only for this area and node. */
  area: AskContext["area"];
  node: string;
  continuation?: boolean;
}

export type Notice =
  | { kind: "tooLong"; limit: number }
  | { kind: "secret" }
  | { kind: "oneAtATime" }
  | { kind: "throttled"; seconds: number }
  | { kind: "trimmed" };

export interface AskSnapshot { turns: readonly Turn[]; pending: boolean; notice?: Notice }

export type SendOutcome = "sent" | "empty" | "tooLong" | "secret" | "busy" | "throttled";

export class AskSession {
  private turns: Turn[] = [];
  private notice?: Notice;
  private controller?: AbortController;
  private nextReview?: { turn: Turn; context: AskContext };
  private sent: number[] = [];
  private nextId = 1;
  private listeners = new Set<() => void>();
  private snap: AskSnapshot = { turns: [], pending: false };

  constructor(private readonly answer: AskAnswerPort, private readonly now: () => number = Date.now) {}

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };

  snapshot = (): AskSnapshot => this.snap;

  private changed(): void {
    this.snap = { turns: [...this.turns], pending: this.controller !== undefined, notice: this.notice };
    for (const listener of this.listeners) listener();
  }

  /** The bounded, plain-text history the answering path may read. */
  history(): AskPair[] {
    return this.turns.filter(turn => turn.reply && turn.reply.kind !== "failed")
      .slice(-limits.contextPairs)
      .map(turn => ({ words: turn.words, reply: replyText(turn.reply as AskReply) }));
  }

  dismissNotice(): void {
    if (!this.notice) return;
    this.notice = undefined;
    this.changed();
  }

  /** Validate and start one request. Returns at once; `idle()` resolves when the answer has settled. */
  send(raw: string, context: Omit<AskContext, "history">): SendOutcome {
    const words = raw.trim();
    if (!words) return "empty";
    if (byteLength(words) > limits.questionBytes) {
      this.notice = { kind: "tooLong", limit: limits.questionBytes };
      this.changed();
      return "tooLong";
    }
    if (looksSecret(words) || pastedCredential(words) || announcedCredential(words)) {
      this.notice = { kind: "secret" };
      this.changed();
      return "secret";
    }
    if (this.controller) {
      this.notice = { kind: "oneAtATime" };
      this.changed();
      return "busy";
    }
    const now = this.now();
    this.sent = this.sent.filter(time => now - time < limits.windowMs);
    if (this.sent.length >= limits.perMinute) {
      const seconds = Math.max(1, Math.ceil((this.sent[0] + limits.windowMs - now) / 1000));
      this.notice = { kind: "throttled", seconds };
      this.changed();
      return "throttled";
    }
    this.sent.push(now);
    const turn: Turn = { id: this.nextId++, words, area: context.area, node: context.node };
    const history = this.history();
    const card = this.turns.find(item => item.proposal === "open" && item.area === context.area && item.node === context.node);
    const pendingReview = card?.reply?.kind === "proposal" ? card.reply.proposal.review?.id : undefined;
    this.start(turn, { ...context, history, pendingReview: pendingReview ?? "none" });
    return "sent";
  }

  private start(turn: Turn, context: AskContext): void {
    this.turns.push(turn);
    this.notice = undefined;
    const controller = new AbortController();
    this.controller = controller;
    this.changed();
    this.inflight = this.request(turn, turn.words, context, controller);
  }

  private inflight: Promise<void> = Promise.resolve();

  /** Resolves when no request is in flight. */
  async idle(): Promise<void> {
    let current: Promise<void>;
    do {
      current = this.inflight;
      await current;
    } while (current !== this.inflight);
  }

  private async request(turn: Turn, words: string, context: AskContext, controller: AbortController): Promise<void> {
    let reply: AskReply | { kind: "failed" };
    try {
      reply = await this.answer.ask(words, context, controller.signal);
    } catch {
      reply = { kind: "failed" };
    }
    if (controller.signal.aborted) return;
    this.controller = undefined;
    this.settle(turn, reply, context.pendingReview);
    this.trim();
    if (!this.continueReview()) this.changed();
  }

  private continueReview(): boolean {
    const next = this.nextReview;
    if (!next || this.controller) return false;
    this.nextReview = undefined;
    if (this.turns.some(turn => turn.proposal === "open")) return false;
    this.start(next.turn, next.context);
    return true;
  }

  private settle(turn: Turn, reply: AskReply | { kind: "failed" }, pendingReview?: string): void {
    if (reply.kind === "throttled") {
      this.notice = { kind: "throttled", seconds: Math.max(1, Math.ceil(reply.retryAfterMs / 1000)) };
    }
    if ("text" in reply && typeof reply.text === "string") {
      const screened = screenText(reply.text);
      turn.reply = { ...reply, text: screened.text } as AskReply;
      turn.withheld = screened.withheld || ("withheld" in reply && reply.withheld === true);
      turn.cut = screened.cut;
    } else {
      turn.reply = reply;
    }
    // A pending review stays through later questions ("Yes, do it." points back at its confirm button, row 58).
    // Only a newer proposal supersedes it (one review confirmable at a time), or the administrator's request to
    // drop it, which the answering route marks `dismiss` (row 59).
    const supersedes = turn.reply.kind === "proposal" && !turn.withheld;
    const answer = turn.reply.kind === "answer" ? turn.reply : undefined;
    // A lost response may have interrupted this review on the server. An explicit rejection leaves it intact.
    const withdrawn = answer?.withdrawnFollowUp ?? (reply.kind === "failed" ? pendingReview : undefined);
    if (supersedes || (answer?.dismiss && !withdrawn)) {
      for (const other of this.turns) if (other !== turn && other.proposal === "open") other.proposal = "discarded";
    }
    if (withdrawn) {
      for (const other of this.turns) {
        const review = other.reply?.kind === "proposal" ? other.reply.proposal.review : undefined;
        if (review?.id !== withdrawn) continue;
        review.hasNext = false;
        if (answer?.dismiss && (other.proposal === "open" || other.proposal === "stale")) {
          other.cancelledByServer = true;
          other.proposal = "discarded";
        }
      }
      if (this.nextReview?.context.afterReview === withdrawn) this.nextReview = undefined;
    }
    if (turn.reply.kind === "proposal") turn.proposal = turn.withheld ? "discarded" : "open";
  }

  /** Evict whole oldest pairs beyond eight pairs or 32 KiB. */
  private trim(): void {
    let trimmed = false;
    const size = () => this.turns.reduce((sum, turn) =>
      sum + byteLength(turn.words) + byteLength(turn.reply && turn.reply.kind !== "failed" ? replyText(turn.reply) : ""), 0);
    while (this.turns.length > limits.historyPairs || (this.turns.length > 1 && size() > limits.historyBytes)) {
      const oldest = this.turns.findIndex(turn => turn.proposal !== "open");
      this.turns.splice(oldest, 1);
      trimmed = true;
    }
    if (trimmed && !this.notice) this.notice = { kind: "trimmed" };
  }

  /** The page or node changed: no proposal from before may still be confirmed. */
  invalidate(area: string, node: string): void {
    let any = false;
    for (const turn of this.turns) {
      if (turn.proposal === "open" && (turn.area !== area || turn.node !== node)) {
        turn.proposal = "stale";
        any = true;
      }
    }
    const next = this.nextReview?.turn;
    if (next && (next.area !== area || next.node !== node)) this.nextReview = undefined;
    const pending = this.turns.at(-1);
    if (pending?.continuation && !pending.reply && (pending.area !== area || pending.node !== node)) {
      this.controller?.abort();
      this.controller = undefined;
      this.turns.pop();
      any = true;
    }
    if (any) this.changed();
  }

  setProposal(id: number, state: Exclude<ProposalState, "open">, outcome?: string,
    advance?: Pick<AskContext, "locale" | "nodeName">): void {
    const turn = this.turns.find(item => item.id === id);
    if (!turn || turn.proposal === undefined || turn.proposal === "done") return;
    // A submitted change always records its result, even if the page changed while it ran.
    if (state !== "done" && turn.proposal !== "open") return;
    const wasOpen = turn.proposal === "open";
    turn.proposal = state;
    // The page's result stays on the card; it is never part of the history the model reads.
    if (outcome !== undefined) turn.outcome = outcome;
    const review = turn.reply?.kind === "proposal" ? turn.reply.proposal.review : undefined;
    if (advance && wasOpen && review?.hasNext) {
      this.nextReview = {
        turn: { id: this.nextId++, area: turn.area, node: turn.node, words: turn.words, continuation: true },
        context: { ...advance, area: turn.area, node: turn.node, afterReview: review.id, history: [] },
      };
    }
    if (!this.continueReview()) this.changed();
  }

  /** The open proposal of a turn, if it is still the one the administrator may confirm. */
  openProposal(id: number): AskProposal | undefined {
    const turn = this.turns.find(item => item.id === id);
    return turn?.proposal === "open" && turn.reply?.kind === "proposal" ? turn.reply.proposal : undefined;
  }

  /** Sign-out, lock or leaving Admin: drop everything and stop the request in flight. */
  /** End the session: abort the request in flight and forget everything. The store stays usable,
   *  so a remount (React StrictMode runs effects twice) starts an empty session. */
  dispose(): void {
    this.controller?.abort();
    this.controller = undefined;
    this.nextReview = undefined;
    this.turns = [];
    this.sent = [];
    this.notice = undefined;
    this.changed();
  }
}

export function replyText(reply: AskReply): string {
  return "text" in reply && typeof reply.text === "string" ? reply.text : "";
}
