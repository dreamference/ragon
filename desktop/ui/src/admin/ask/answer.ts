// The production answer port: the node-local answering route of rel11-ask-ref (`POST /api/admin/ask`,
// message `admin/ask`; `admin/askClear` ends the server's copy of the conversation). Every field of the
// reply is checked here; anything unexpected becomes a refusal, never text the box would act on.
import { areas, type Area } from "../english";
import type { Inputs } from "../transport";
import type { AskAnswerPort, AskContext, AskProposal, AskReply, AskTarget } from "./port";

export type AskMessage = { type: string } & Record<string, unknown>;
export type AskSend = (message: AskMessage) => Promise<{ status: number; body: unknown }>;

const controlId = /^[a-z0-9][a-z0-9._-]{0,127}$/i;
const nodeId = /^[A-Za-z0-9._:-]{1,128}$/;

function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
}
const text = (value: unknown) => typeof value === "string" ? value : undefined;
const area = (value: unknown): Area | undefined =>
  typeof value === "string" && Object.hasOwn(areas, value) ? value as Area : undefined;

function target(value: unknown, node: string): AskTarget | undefined {
  const fields = record(value);
  const page = area(fields?.page);
  if (!fields || !page) return undefined;
  const control = text(fields.control);
  const at = text(fields.node);
  return {
    area: page,
    node: at && nodeId.test(at) ? at : node,
    control: control && controlId.test(control) ? control : undefined,
  };
}

/** A citation names a fact id (`fact.<page>.<name>`, `<page>.<name>` or a control id) and when it was seen. */
function evidence(value: unknown, context: AskContext): AskTarget[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const found: AskTarget[] = [];
  for (const item of value.slice(0, 8)) {
    const fields = record(item);
    const id = text(fields?.id);
    if (!id || !controlId.test(id)) continue;
    const parts = id.split(".");
    const page = area(parts[0] === "fact" ? parts[1] : parts[0]) ?? context.area;
    const observed = text(fields?.observedAt);
    found.push({ area: page, node: context.node, control: id,
      observedAt: observed && !Number.isNaN(Date.parse(observed)) ? observed : undefined });
  }
  return found.length ? found : undefined;
}

function proposal(value: unknown, node: string): AskProposal | undefined {
  const fields = record(value);
  const action = text(fields?.action);
  if (!fields || !action || !controlId.test(action)) return undefined;
  const at = text(fields.node);
  const inputs = record(fields.inputs) ?? {};
  return { action, node: at && nodeId.test(at) ? at : node, inputs: inputs as Inputs };
}

const seconds = (value: unknown, fallback: number) =>
  typeof value === "number" && Number.isFinite(value) && value > 0 ? Math.min(value, 3600) * 1000 : fallback;

/** Map one route reply to what the box renders. Exported for tests. */
export function askReply(status: number, body: unknown, context: AskContext): AskReply {
  const fields = record(body) ?? {};
  const state = text(fields.state);
  if (state === "busy" || (status === 503 && state !== "down")) return { kind: "busy", retryAfterMs: seconds(fields.retryAfter, 10_000) };
  if (state === "down") return { kind: "down" };
  if (state === "throttled" || status === 429) return { kind: "throttled", retryAfterMs: seconds(fields.retryAfter, 10_000) };
  if (state === "refused" && fields.reason === "tooLong") return { kind: "tooLong", limit: 2048 };
  if (status !== 200 || state !== "answer") return { kind: "refusal", text: "" };
  const words = text(fields.text) ?? "";
  if (fields.withheld !== undefined) return { kind: "answer", text: "", withheld: true };
  const asked = text(fields.question);
  if (asked) return { kind: "question", text: words ? `${words}\n${asked}` : asked };
  if (fields.proposal !== undefined) {
    const proposed = proposal(fields.proposal, context.node);
    return proposed ? { kind: "proposal", text: words || undefined, proposal: proposed } : { kind: "refusal", text: words };
  }
  if (fields.destination !== undefined) {
    const place = target(fields.destination, context.node);
    return place ? { kind: "destination", text: words || undefined, target: place } : { kind: "refusal", text: words };
  }
  return { kind: "answer", text: words, evidence: evidence(fields.citations, context) };
}

/** The route takes one line without a leading dash; the box's byte limit has already been applied. */
export function routeQuestion(words: string): string {
  return words.replace(/\s+/g, " ").trim().replace(/^-+\s*/, "");
}

/** A version 4 UUID; `crypto.randomUUID` exists only in secure contexts, so build it from random bytes. */
export function nonce(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 0x0f) | 0x40;
  bytes[8] = (bytes[8] & 0x3f) | 0x80;
  const hex = [...bytes].map(byte => byte.toString(16).padStart(2, "0")).join("");
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

export function createAskAnswerPort(send: AskSend, uuid: () => string = nonce): AskAnswerPort {
  return {
    async ask(question, context, signal) {
      const control = context.field && controlId.test(context.field) ? context.field : undefined;
      const answer = await send({ type: "admin/ask", node: context.node, page: context.area, control,
        question: routeQuestion(question), nonce: uuid() });
      if (signal.aborted) throw new Error("aborted");
      return askReply(answer.status, answer.body, context);
    },
    async clear() {
      await send({ type: "admin/askClear" });
    },
  };
}
