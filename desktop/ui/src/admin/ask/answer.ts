// The production answer port on the official Admin REST v1 (spec/admin-rest-api): `askAdmin`
// (POST assistant/answers) and `adminReference` (GET assistant/reference). Nothing else: no page text,
// no facts, no nonce; the node keeps the conversation in the authenticated session. The port names an
// operation and its inputs; the generated transport (restRequest) builds the request, so no URL or
// fetch lives here. Every field of a reply is checked; anything unexpected becomes a refusal.
import { areas, type Area } from "../english";
import { translate } from "../../i18n";
import type { Inputs } from "../transport";
import { limits } from "./session";
import type { AskAnswerPort, AskContext, AskProposal, AskReferenceEntry, AskReply, AskTarget } from "./port";

/**
 * One call of an official operation, in restRequest's RestCall shape: a read (adminReference) puts its
 * inputs in the query, a change (askAdmin) sends them as the JSON body. `retryAfter` is the Retry-After
 * header in seconds.
 */
export type AskOperation = "askAdmin" | "adminReference";
export interface AskCall { operation: AskOperation; inputs: Record<string, unknown> }
export interface AskResponse { status: number; body: unknown; retryAfter?: number }
export type AskRestSend = (call: AskCall) => Promise<AskResponse>;

const controlId = /^[a-z0-9][a-z0-9._-]{0,127}$/i;
const nodeId = /^[A-Za-z0-9._:-]{1,128}$/;
const reviewId = /^[A-Za-z0-9._:-]{1,256}$/;
/** The schema's own bound (askAdmin question maxLength). */
export const questionMax = 4000;
/** Reference pages read per box session: 200 entries a page. */
const referencePages = 20;

function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
}
const text = (value: unknown) => typeof value === "string" ? value : undefined;
const area = (value: unknown): Area | undefined =>
  typeof value === "string" && Object.hasOwn(areas, value) ? value as Area : undefined;

/** One adminReference item `{id, attributes: [{key, value}]}` as a local reference entry, or nothing. */
export function referenceEntry(item: unknown): AskReferenceEntry | undefined {
  const fields = record(item);
  const id = text(fields?.id);
  if (!fields || !id || !controlId.test(id) || !Array.isArray(fields.attributes)) return undefined;
  const attribute = (...keys: string[]) => {
    for (const key of keys) {
      const found = fields.attributes as unknown[];
      for (const entry of found) {
        const pair = record(entry);
        if (pair?.key === key && typeof pair.value === "string" && pair.value.trim()) return pair.value.trim();
      }
    }
    return undefined;
  };
  // Only the reference's own page attribute places an entry; an action no page presents has none, whatever its id.
  const page = area(attribute("page", "area"));
  const label = attribute("label", "title", "name");
  if (!label) return undefined;
  // A control on several pages lists them all (`pages`, comma separated); only known pages count.
  const pages = (attribute("pages") ?? "").split(",").map(item => area(item.trim())).filter(item => item !== undefined);
  return { id, page, ...(page && pages.length > 1 ? { pages } : {}), label: label.slice(0, 200),
    text: attribute("text", "description", "help")?.slice(0, 1000) };
}

/** A reference id as a place: the installed reference names its page; an id it does not hold is dropped. */
function place(id: string, entries: readonly AskReferenceEntry[], node: string): AskTarget | undefined {
  const entry = entries.find(item => item.id === id);
  if (!entry?.page) return undefined;
  return { area: entry.page, node, control: entry.id === entry.page ? undefined : entry.id };
}

/** The answering route's checked destination `{node, page, control?}`: the node and page it names, ids only. */
function destination(value: unknown, node: string): AskTarget | undefined {
  const fields = record(value);
  const page = area(fields?.page);
  if (!fields || !page) return undefined;
  const at = text(fields.node);
  const control = text(fields.control);
  if (control !== undefined && control !== "" && control !== page && !controlId.test(control)) return undefined;
  return { area: page, node: at && nodeId.test(at) ? at : node,
    control: control && control !== page ? control : undefined };
}

/** The page whose English name the node gives as a source; `areas` answers in the current language. */
function sourcePage(value: unknown, node: string): AskTarget | undefined {
  const page = text(value)?.split(" → ")[0];
  const found = page && (Object.keys(areas) as Area[]).find(id => areas[id] === translate(page));
  return found ? { area: found, node } : undefined;
}

/**
 * The route's citations `[{id, value, source, observedAt}]`: the fact's place from the installed reference,
 * else the page its id names (`fact.<page>.<name>`), else the page the node gives as its source ("Accounts",
 * "Accounts → Groups"), with the time it was seen. So a source stays shown when the reference could not be
 * read. The value is not shown from here.
 */
function citations(value: unknown, entries: readonly AskReferenceEntry[], node: string): AskTarget[] {
  if (!Array.isArray(value)) return [];
  const found: AskTarget[] = [];
  for (const item of value.slice(0, 8)) {
    const fields = record(item);
    const id = text(fields?.id);
    if (!id || !controlId.test(id)) continue;
    const parts = id.split(".");
    // A fact of another fleet node names that node; anything else is the node asked about.
    const cited = text(fields?.node);
    const where = cited && nodeId.test(cited) ? cited : node;
    const at = place(id, entries, where) ?? (parts[0] === "fact" && area(parts[1]) ? { area: area(parts[1])!, node: where } : sourcePage(fields?.source, where));
    if (!at) continue;
    const observed = text(fields?.observedAt);
    found.push(observed && !Number.isNaN(Date.parse(observed)) ? { ...at, observedAt: observed } : at);
  }
  return found;
}

function proposal(value: unknown, node: string): AskProposal | undefined {
  const fields = record(value);
  const action = text(fields?.action);
  const inputs = record(fields?.inputs);
  if (!fields || !action || !controlId.test(action) || !inputs) return undefined;
  const at = text(fields.node);
  const id = text(fields.id);
  const expires = text(fields.expiresAt);
  // The server's review of this proposal, handed on to the action port; the page still confirms it.
  const review = id && reviewId.test(id) && expires && !Number.isNaN(Date.parse(expires)) ? { id, expiresAt: expires } : undefined;
  return { action, node: at && nodeId.test(at) ? at : node, inputs: inputs as Inputs, ...(review ? { review } : {}) };
}

const retry = (seconds: number | undefined) =>
  seconds !== undefined && Number.isFinite(seconds) && seconds >= 0 ? Math.min(seconds, 3600) * 1000 : 10_000;

/** Map one askAdmin reply (200 Proposal or an Error) to what the box renders. Exported for tests. */
export function askReply(response: AskResponse, context: AskContext, entries: readonly AskReferenceEntry[] = []): AskReply {
  const { status, body } = response;
  if (status !== 200) {
    const error = record(record(body)?.error);
    const code = text(error?.code) ?? "";
    if (status === 429) return { kind: "throttled", retryAfterMs: retry(response.retryAfter) };
    // Busy is the 503 that says when to come back (Retry-After) or names itself busy; any other 502/503 is down.
    if (status === 503 && (response.retryAfter !== undefined || /busy|capacity|overload/i.test(code)))
      return { kind: "busy", retryAfterMs: retry(response.retryAfter) };
    if (status === 502 || status === 503) return { kind: "down" };
    const fields = Array.isArray(error?.fields) ? error.fields : [];
    if (status === 413 || (status === 400 && fields.some(field => record(field)?.field === "question")))
      return { kind: "tooLong", limit: limits.questionBytes };
    return { kind: "refusal", text: "" };
  }
  const fields = record(body);
  const summary = text(fields?.summary);
  if (!fields || summary === undefined || !Array.isArray(fields.referenceIds) || !("review" in fields))
    return { kind: "refusal", text: "" };
  if (fields.review !== null) {
    const proposed = proposal(fields.review, context.node);
    return proposed ? { kind: "proposal", text: summary || undefined, proposal: proposed } : { kind: "refusal", text: summary };
  }
  // The node's answering route adds checked fields beside Proposal (rel11-ask-ref): a withheld reply, a question
  // back, a destination with its node and page, and fact citations. Each is read as ids and re-checked here.
  if (fields.withheld !== undefined) return { kind: "answer", text: "", withheld: true };
  // The administrator asked to drop the pending review (row 59); it never proposes anything itself.
  if (fields.dismiss === true) return { kind: "answer", text: summary, dismiss: true };
  // The facts the answer rests on are shown whatever else the reply does (a question back, a destination):
  // r7 rows 01 02 40 46 87 and 03-16 cited facts the page then dropped.
  const cites = citations(fields.citations, entries, context.node);
  const shown = (extra: readonly AskTarget[] = []) => { const all = [...cites, ...extra]; return all.length ? { evidence: all } : {}; };
  const clarify = text(fields.clarify);
  if (clarify) return { kind: "question", text: summary || clarify, ...shown() };
  // A refusal (spec rows 52, 58): said, never proposed; it may point at the page control that handles it.
  if (fields.refused === true) {
    const target = fields.destination === undefined ? undefined : destination(fields.destination, context.node);
    return target ? { kind: "refusal", text: summary, target } : { kind: "refusal", text: summary };
  }
  if (fields.destination !== undefined) {
    const target = destination(fields.destination, context.node);
    // The destination is the answer's one page link, shown as a button; the box never follows it by itself.
    return target ? { kind: "answer", text: summary, target, ...shown() } : { kind: "refusal", text: summary };
  }
  const ids = fields.referenceIds.filter((id): id is string => typeof id === "string" && controlId.test(id)).slice(0, 8);
  const places = ids.map(id => place(id, entries, context.node)).filter(item => item !== undefined);
  if (ids.length === 1 && places.length === 1) return { kind: "answer", text: summary, target: places[0], ...shown() };
  const evidence = [...cites, ...places];
  return { kind: "answer", text: summary, evidence: evidence.length ? evidence : undefined };
}

/** One line, no leading dash, within the schema's bound; the box's byte limit has already been applied. */
export function routeQuestion(words: string): string {
  return words.replace(/\s+/g, " ").trim().replace(/^-+\s*/, "").slice(0, questionMax);
}

export function createAskAnswerPort(send: AskRestSend): AskAnswerPort {
  let installed: Promise<AskReferenceEntry[]> | undefined;
  const reference = () => installed ??= (async () => {
    const entries: AskReferenceEntry[] = [];
    let token: string | undefined;
    for (let page = 0; page < referencePages; page++) {
      const reply = await send({ operation: "adminReference", inputs: token ? { pageSize: 200, pageToken: token } : { pageSize: 200 } });
      const fields = record(reply.body);
      // A failed or malformed page fails the read, so the next call reads again instead of keeping a partial list.
      if (reply.status !== 200 || !fields || !Array.isArray(fields.items)) throw new Error(`reference ${reply.status}`);
      for (const item of fields.items) {
        const entry = referenceEntry(item);
        if (entry) entries.push(entry);
      }
      token = text(fields.nextPageToken);
      if (!token) break;
    }
    return entries;
  })().catch(error => { installed = undefined; throw error; });
  return {
    reference,
    async ask(question, context, signal) {
      const focus = context.field && controlId.test(context.field) ? context.field : undefined;
      const inputs: Record<string, unknown> = { node: context.node, page: context.area, question: routeQuestion(question) };
      if (focus) inputs.focus = focus;
      if (context.pendingReview) inputs.pendingReview = context.pendingReview;
      // The selected row (askAdmin rowKind/rowId); the node checks it against its own list. A node row is the node.
      if (context.row && context.row.kind !== "node") Object.assign(inputs, { rowKind: context.row.kind, rowId: context.row.id });
      const answer = await send({ operation: "askAdmin", inputs });
      if (signal.aborted) throw new Error("aborted");
      const fields = record(answer.body);
      const cited = (key: string) => Array.isArray(fields?.[key]) && (fields[key] as unknown[]).length > 0;
      let unread = false;
      const entries = answer.status === 200 && (cited("referenceIds") || cited("citations"))
        ? await reference().catch(() => { unread = true; return [] as AskReferenceEntry[]; }) : [];
      const reply = askReply(answer, context, entries);
      // An answer whose sources only the unread reference could name is not shown as if it had none: the box
      // says it could not answer and the question can be asked again, which reads the reference again.
      if (unread && cited("citations") && reply.kind === "answer" && !reply.withheld && !reply.evidence && !reply.target)
        throw new Error("reference unread");
      return reply;
    },
  };
}
