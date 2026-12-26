// The requests of one `ragon app-server` child that wait for an answer, and what the card of each could
// show. A server counts its request ids, and two requests can be the same in every field, so neither says
// which one a person saw. The host therefore gives each request that arrives a value of its own
// (`arrival`, beside the id on the message for the panel). An answer that allows something names it in
// `seen`, with what its card showed; an answer without it, or with another one, is not sent.
//
// The files of a change are not in its request. The server fixes them before it asks, so the list its
// item had when the request came is the one that is asked about; a later message can only withdraw it.

import { randomUUID } from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import { shownChanges, type ShownChange } from "../../../desktop/shared/shown-changes";

type Json = Record<string, unknown>;
const isObject = (value: unknown): value is Json => typeof value === "object" && value !== null && !Array.isArray(value);
const text = (value: unknown): string => (typeof value === "string" ? value : "");

const FILE_CHANGE = "item/fileChange/requestApproval";
const PATCHED = "item/fileChange/patchUpdated";
/** The approvals the server keeps one of for each call of a turn: a newer one takes the older one's answer. */
const ONE_PER_CALL = new Set([FILE_CHANGE, "item/commandExecution/requestApproval", "execCommandApproval", "applyPatchApproval"]);

/** How many changes one child can make the host remember. A forgotten one is not accepted. */
const MAX_ITEMS = 1024;

interface Waiting {
  arrival: string;
  method: string;
  params: unknown;
  thread: string;
  turn: string;
  item: string;
  /** What the server finds the waiting call by, within the turn. */
  call: string;
  /** The files its item had when it arrived; null when they were not known, or a later message said otherwise. */
  files: ShownChange[] | null;
  /** The server does not wait for this one any more, though it has not said so. */
  over: boolean;
}

/** Whether an answer only refuses, which no request can be harmed by. */
function refuses(answer: Json): boolean {
  if (!("result" in answer)) return true;
  if (!isObject(answer.result)) return false;
  const { decision, action, ...rest } = answer.result;
  if (decision !== undefined) return ["decline", "cancel", "denied", "abort"].includes(decision as string);
  // An MCP server's question is refused with an action.
  return ["decline", "cancel"].includes(action as string) && Object.entries(rest).every(([key, value]) => key === "_meta" || value === null);
}

export class WaitingRequests {
  private readonly requests = new Map<string, Waiting>();
  /** The newest list of files of each change, by thread, turn and item; null when it could not be read. */
  private readonly items = new Map<string, ShownChange[] | null>();

  get size(): number {
    return this.requests.size;
  }

  /** The ids of the requests, as JSON. */
  keys(): string[] {
    return [...this.requests.keys()];
  }

  delete(key: string): void {
    this.requests.delete(key);
  }

  clear(): void {
    this.requests.clear();
    this.items.clear();
  }

  /** Takes in one request and returns its value: the same only for one that is sent again while it waits. */
  arrive(key: string, method: string, params: unknown): string {
    const before = this.requests.get(key);
    if (before && before.method === method && isDeepStrictEqual(before.params, params)) return before.arrival;
    const fields = isObject(params) ? params : {};
    const [thread, turn, item] = [text(fields.threadId) || text(fields.conversationId), text(fields.turnId), text(fields.itemId) || text(fields.callId)];
    const call = text(fields.approvalId) || item;
    if (ONE_PER_CALL.has(method) && call) {
      for (const [other, entry] of this.requests) {
        if (other !== key && ONE_PER_CALL.has(entry.method) && entry.thread === thread && entry.turn === turn && entry.call === call) entry.over = true;
      }
    }
    const files = (thread && turn && item && this.items.get(JSON.stringify([thread, turn, item]))) || null;
    const arrival = randomUUID();
    this.requests.set(key, { arrival, method, params, thread, turn, item, call, files, over: false });
    return arrival;
  }

  /** Takes in any other message of the child. */
  hear(message: Json): void {
    const params = isObject(message.params) ? message.params : {};
    const thread = text(params.threadId);
    switch (message.method) {
      case undefined:
        if (isObject(message.result) && isObject(message.result.thread)) this.describe(message.result.thread);
        break;
      case "serverRequest/resolved":
        // Answered elsewhere, or ended with its turn: it takes no answer any more.
        if ("requestId" in params) this.requests.delete(JSON.stringify(params.requestId));
        break;
      case PATCHED:
        this.tell(thread, text(params.turnId), { type: "fileChange", id: params.itemId, changes: params.changes });
        break;
      case "item/started":
      case "item/completed":
        this.tell(thread, text(params.turnId), params.item);
        break;
      case "turn/started":
      case "turn/completed": {
        const turn = isObject(params.turn) ? params.turn : {};
        const id = text(turn.id) || text(params.turnId);
        for (const item of Array.isArray(turn.items) ? (turn.items as unknown[]) : []) this.tell(thread, id, item);
        // The server withdraws what a turn asked when it ends, and when another one begins.
        for (const entry of this.requests.values()) {
          if (!entry.turn || (thread && entry.thread !== thread)) continue;
          if (message.method === "turn/completed" ? !id || entry.turn === id : id && entry.turn !== id) entry.over = true;
        }
        break;
      }
    }
  }

  /** A thread as an answer of the server describes it, which can be older than what is known: one that says otherwise is not known. */
  private describe(thread: Json): void {
    for (const turn of Array.isArray(thread.turns) ? (thread.turns as unknown[]) : []) {
      if (!isObject(turn) || !Array.isArray(turn.items)) continue;
      for (const item of turn.items as unknown[]) this.tell(text(thread.id), text(turn.id), item, true);
    }
  }

  private tell(thread: string, turn: string, item: unknown, described = false): void {
    const id = isObject(item) ? text(item.id) : "";
    if (!thread || !turn || !id) return this.doubt(thread, turn, id);
    const key = JSON.stringify([thread, turn, id]);
    const known = this.items.get(key);
    const { type, changes } = item as Json;
    if (type !== "fileChange" && known === undefined) return;
    let files = type === "fileChange" ? shownChanges(changes, "with texts") : null;
    if (described && known !== undefined && !isDeepStrictEqual(known, files)) files = null;
    this.items.delete(key);
    this.items.set(key, files);
    if (this.items.size > MAX_ITEMS) this.items.delete(this.items.keys().next().value!);
    this.withdraw((entry) => entry.thread === thread && entry.turn === turn && entry.item === id && !isDeepStrictEqual(entry.files, files));
  }

  /** A message that does not say whose item it is about may be about any that fits; an empty name is any. */
  private doubt(thread: string, turn: string, item: string): void {
    const about = (of: string, on: string, id: string) => (!thread || of === thread) && (!turn || on === turn) && (!item || id === item);
    for (const key of this.items.keys()) {
      const [of, on, id] = JSON.parse(key) as [string, string, string];
      if (about(of, on, id)) this.items.set(key, null);
    }
    this.withdraw((entry) => about(entry.thread, entry.turn, entry.item));
  }

  private withdraw(from: (entry: Waiting) => boolean): void {
    for (const entry of this.requests.values()) if (entry.files && from(entry)) entry.files = null;
  }

  /**
   * Whether an answer may go to the request that waits under its id: asked by the last component before
   * the child, with nothing between this and the writing. A refusal always may.
   */
  takes(key: string, answer: Json, seen: unknown): boolean {
    const request = this.requests.get(key);
    if (!request || refuses(answer)) return true;
    if (request.over || !isObject(seen) || seen.arrival !== request.arrival) return false;
    const approval = /approval$/i.test(request.method);
    // A question or a tool call has nothing to approve: its value is enough.
    if ((approval || "method" in seen) && seen.method !== request.method) return false;
    if ((approval || "params" in seen) && !isDeepStrictEqual(seen.params, request.params)) return false;
    if (request.method !== FILE_CHANGE) return true;
    const shown = isObject(seen.item) ? shownChanges(seen.item.changes, "without texts") : null;
    return shown !== null && isDeepStrictEqual(shown, request.files);
  }
}
