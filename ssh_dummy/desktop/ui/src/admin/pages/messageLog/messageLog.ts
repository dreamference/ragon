/** The Admin view of the 30-day message log (KW-6): the primary's `messageLog` v1 operation, read a page at a time. */
import { stripControlAndBidi } from "../../../browserCardModel";

export const MESSAGE_LOG_PAGE = 50;
export const MESSAGE_LOG_MAX_PAGE = 200;

/** How many pages back Older can go. */
const CURSOR_HISTORY = 128;

export interface MessageLogRecord { time: number; direction: "in" | "out"; chat: string; sender: string; text: string }
export interface MessageLogPage { records: MessageLogRecord[]; next: number | null; keepDays: number }
export interface MessageLogSource { page(after: number, limit: number): Promise<unknown> }

const own = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value);
const count = (value: unknown): value is number => typeof value === "number" && Number.isSafeInteger(value) && value >= 0;

/** Checks the primary's answer; anything out of shape, or longer than the page asked for, is refused whole (fail closed). */
export function parseMessageLogPage(answer: unknown, limit: number = MESSAGE_LOG_MAX_PAGE): MessageLogPage {
  if (!own(answer) || !Array.isArray(answer.records) || answer.records.length > limit
    || !(answer.next === null || count(answer.next)) || answer.keepDays !== 30) throw new Error("messageLog");
  const records = answer.records.map((entry): MessageLogRecord => {
    if (!own(entry) || !count(entry.time) || entry.time > 8_640_000_000_000 || (entry.direction !== "in" && entry.direction !== "out")
      || typeof entry.chat !== "string" || typeof entry.sender !== "string" || typeof entry.text !== "string"
      || entry.chat.length > 1024 || entry.sender.length > 1024 || entry.text.length > 16_000) throw new Error("messageLog");
    return { time: entry.time, direction: entry.direction, chat: entry.chat, sender: entry.sender, text: entry.text };
  });
  return { records, next: answer.next as number | null, keepDays: answer.keepDays as number };
}

/** The message the host sends to the primary for one page; the same bounds as `policy.json`. */
export function messageLogRequest(node: string, after: number, limit: number): { type: "admin/v1/messageLog"; node: string; after: number; limit: number } {
  if (!count(after) || !Number.isInteger(limit) || limit < 1 || limit > MESSAGE_LOG_MAX_PAGE) throw new Error("messageLog");
  return { type: "admin/v1/messageLog", node, after, limit };
}

/** A stranger's text as the page shows it: no C0 or C1 control characters (line breaks and tabs stay in a message), no direction overrides. */
export function displayText(text: string, message = false): string {
  return stripControlAndBidi(text, message).replace(/[\u0080-\u009f]/g, "");
}

export interface MessageLogView { records: MessageLogRecord[]; keepDays: number; hasPrevious: boolean; hasNext: boolean; failed: boolean }

/** Paging apart from rendering: a stack of cursors, so Previous returns to the page that was shown. */
export function messageLogController(source: MessageLogSource, limit: number = MESSAGE_LOG_PAGE) {
  const cursors: number[] = [];
  let current = 0;
  let next: number | null = null;
  let last: MessageLogView = { records: [], keepDays: 30, hasPrevious: false, hasNext: false, failed: false };
  let loading = false;
  async function load(after: number, updateHistory: () => void): Promise<MessageLogView> {
    if (loading) return last;
    loading = true;
    try {
      const page = parseMessageLogPage(await source.page(after, limit), limit);
      if (page.next !== null && page.next <= after) throw new Error("messageLog");
      updateHistory();
      current = after;
      next = page.next;
      last = { records: page.records, keepDays: page.keepDays, hasPrevious: cursors.length > 0, hasNext: next !== null, failed: false };
    } catch {
      next = null;
      last = { records: [], keepDays: last.keepDays, hasPrevious: cursors.length > 0, hasNext: false, failed: true };
    } finally {
      loading = false;
    }
    return last;
  }
  return {
    first: () => load(0, () => { cursors.length = 0; }),
    async forward() {
      if (next === null) return last;
      return load(next, () => {
        if (cursors.length === CURSOR_HISTORY) cursors.shift();
        cursors.push(current);
      });
    },
    async back() {
      const before = cursors.at(-1);
      return before === undefined ? last : load(before, () => { cursors.pop(); });
    },
  };
}
