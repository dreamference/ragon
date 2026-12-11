// The composer's context ring (rival study R5; Codex's footer shows "N% context left", so this
// follows it): how much of the model's window (`max_model_len`) the NEXT prompt would fill. Pure
// arithmetic here; ComposerView.tsx draws it and recounts after a typing pause.

import { useEffect, useMemo, useState } from "react";
import { withPastes } from "./composer";
import type { ThreadTokenUsage } from "./protocol/v2/ThreadTokenUsage";

/** The pause after the last keystroke before the draft is recounted. */
export const TYPING_PAUSE_MS = 400;

/** Characters per token for the draft; a deliberate over-estimate (the safer side for a limit). */
export const CHARS_PER_TOKEN = 3;

/** What one attached image is counted as: the server prices it at the real size when sent. */
export const IMAGE_TOKENS = 1500;

/** Tokens held back for thinking at each effort; an unknown effort counts as medium. */
export const EFFORT_RESERVE: Record<string, number> = { minimal: 0, low: 512, medium: 2048, high: 8192, xhigh: 16384, max: 16384 };

export interface ContextCount {
  history: number;
  draft: number;
  images: number;
  effort: number;
  used: number;
  limit: number;
  /** 0-100, rounded; the ring's fill. */
  percent: number;
  level: "ok" | "warn" | "full";
}

export function draftTokens(text: string): number {
  return Math.ceil(text.length / CHARS_PER_TOKEN);
}

export function effortReserve(effort: string | null): number {
  if (effort === null) return EFFORT_RESERVE.medium;
  return EFFORT_RESERVE[effort] ?? EFFORT_RESERVE.medium;
}

/** The count, or null when the server did not say the window (no ring then, never a guess). */
export function countContext(
  usage: ThreadTokenUsage | null, draft: string, images: number, effort: string | null, limitFallback: number | null = null,
): ContextCount | null {
  const limit = usage?.modelContextWindow ?? limitFallback;
  if (!limit || limit <= 0) return null;
  const history = usage?.last.totalTokens ?? 0;
  const parts = { history, draft: draftTokens(draft), images: Math.max(0, images) * IMAGE_TOKENS, effort: effortReserve(effort) };
  const used = parts.history + parts.draft + parts.images + parts.effort;
  const percent = Math.min(100, Math.round((used / limit) * 100));
  return { ...parts, used, limit, percent, level: used >= limit ? "full" : percent >= 80 ? "warn" : "ok" };
}

/** The server has no token-count route, so draft, images and the reserve are estimates; say so. */
export const ESTIMATE_NOTE = "Draft, images and effort reserve are estimates (no server token count).";

/** Format the same settled estimate that the composer displays. */
export function nextPromptDetail(count: ContextCount | null): string | null {
  if (!count) return null;
  const n = (value: number) => value.toLocaleString("en-US");
  return `Next prompt about ${n(count.used)} of ${n(count.limit)} tokens (estimate: history ${n(count.history)} + draft ${n(count.draft)} + images ${n(count.images)} + effort reserve ${n(count.effort)}).`;
}

/** The tooltip: the total, then each thing that counts. */
export function ringTooltip(count: ContextCount): string {
  const n = (value: number) => value.toLocaleString("en-US");
  return [
    `Context: ${n(count.used)} of ${n(count.limit)} tokens (${count.percent}%)`,
    `History ${n(count.history)}`, `Draft ${n(count.draft)}`, `Images ${n(count.images)}`, `Effort reserve ${n(count.effort)}`,
    ESTIMATE_NOTE,
  ].join("\n");
}

/** A trailing-edge debounce: `call` restarts the wait, `cancel` drops it. */
export function debounce<T extends unknown[]>(fn: (...args: T) => void, ms: number): { call: (...args: T) => void; cancel: () => void } {
  let timer: ReturnType<typeof setTimeout> | null = null;
  const cancel = () => { if (timer !== null) { clearTimeout(timer); timer = null; } };
  return { call: (...args) => { cancel(); timer = setTimeout(() => { timer = null; fn(...args); }, ms); }, cancel };
}

/** Work sends the fenced paste text inline. Ask uploads the same attachment as a file. */
export function usePromptEstimate(usage: ThreadTokenUsage | null, draft: string,
  pending: readonly { kind: string; text?: string }[], effort: string | null, inlinePastes: boolean) {
  const block = useMemo(() => inlinePastes
    ? withPastes("", pending.flatMap(item => item.text === undefined ? [] : [item.text]))
    : "", [inlinePastes, pending]);
  const messageForSend = useMemo(() => (message: string) => {
    if (!block) return message;
    return message.trim() ? `${message.trim()}\n\n${block}` : block;
  }, [block]);
  const [settled, setSettled] = useState(draft);
  useEffect(() => {
    const update = debounce(setSettled, TYPING_PAUSE_MS);
    update.call(draft);
    return update.cancel;
  }, [draft]);
  const images = pending.filter(item => item.kind === "image").length;
  const count = useMemo(() => countContext(usage, messageForSend(settled), images, effort),
    [usage, messageForSend, settled, images, effort]);
  return { count, messageForSend };
}
