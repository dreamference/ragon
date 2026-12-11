// The composer's context ring (rival study R5) against stand-in usage: what counts, the limit,
// the typing pause, and the markup. No window, no server.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";

import appSource from "./App.tsx?raw";
import { StatusMenu, statusLines } from "./StatusButton";
import { ContextRing } from "./ComposerView";
import { countContext, nextPromptDetail, debounce, draftTokens, effortReserve, IMAGE_TOKENS, ringTooltip } from "./contextRing";
import type { ThreadTokenUsage } from "./protocol/v2/ThreadTokenUsage";

const breakdown = (totalTokens: number) => ({ totalTokens, inputTokens: totalTokens, cachedInputTokens: 0, cacheWriteInputTokens: 0, outputTokens: 0, reasoningOutputTokens: 0 });
const usage = (used: number, window: number | null): ThreadTokenUsage => ({ total: breakdown(used), last: breakdown(used), modelContextWindow: window });

afterEach(() => vi.useRealTimers());

describe("countContext", () => {
  it("adds history, draft, images and the effort reserve against max_model_len", () => {
    const count = countContext(usage(10_000, 100_000), "x".repeat(300), 2, "high")!;
    expect(count).toMatchObject({ history: 10_000, draft: 100, images: 2 * IMAGE_TOKENS, effort: 8192, limit: 100_000 });
    expect(count.used).toBe(10_000 + 100 + 3000 + 8192);
    expect(count.percent).toBe(21);
    expect(count.level).toBe("ok");
  });
  it("grows with the draft and with an effort step", () => {
    const base = countContext(usage(1000, 50_000), "", 0, "low")!;
    expect(countContext(usage(1000, 50_000), "word ".repeat(100), 0, "low")!.used).toBeGreaterThan(base.used);
    expect(countContext(usage(1000, 50_000), "", 0, "high")!.used).toBeGreaterThan(base.used);
  });
  it("shows no ring without a window (never a guess), and a fresh thread counts from zero history", () => {
    expect(countContext(usage(5, null), "", 0, null)).toBeNull();
    expect(countContext(null, "hi", 0, null)).toBeNull();
    expect(countContext(null, "hi", 0, null, 8192)!.history).toBe(0);
  });
  it("warns near the limit and is full over it, capped at 100%", () => {
    expect(countContext(usage(85_000, 100_000), "", 0, "minimal")!.level).toBe("warn");
    const over = countContext(usage(99_000, 100_000), "y".repeat(30_000), 0, "max")!;
    expect(over.level).toBe("full");
    expect(over.percent).toBe(100);
  });
  it("counts an unknown effort as medium and rounds the draft up", () => {
    expect(effortReserve("weird")).toBe(effortReserve("medium"));
    expect(effortReserve(null)).toBe(effortReserve("medium"));
    expect(draftTokens("ab")).toBe(1);
  });
  it("the tooltip names every part that counts", () => {
    const tip = ringTooltip(countContext(usage(1234, 8192), "hello", 1, "medium")!);
    for (const word of ["History 1,234", "Draft 2", "Images 1,500", "Effort reserve 2,048", "of 8,192"]) expect(tip).toContain(word);
  });
});

describe("debounce (the typing pause)", () => {
  it("recounts once, after the last keystroke", () => {
    vi.useFakeTimers();
    const seen: string[] = [];
    const wait = debounce((text: string) => seen.push(text), 400);
    wait.call("a"); vi.advanceTimersByTime(300);
    wait.call("ab"); vi.advanceTimersByTime(300);
    expect(seen).toEqual([]);
    vi.advanceTimersByTime(100);
    expect(seen).toEqual(["ab"]);
  });
  it("cancel drops a pending recount", () => {
    vi.useFakeTimers();
    const seen: string[] = [];
    const wait = debounce((text: string) => seen.push(text), 400);
    wait.call("a"); wait.cancel(); vi.advanceTimersByTime(1000);
    expect(seen).toEqual([]);
  });
});

describe("ContextRing", () => {
  const html = (limit: number | null) => renderToStaticMarkup(createElement(ContextRing, {
    count: countContext(usage(40_000, limit), "", 0, "minimal"),
  }));
  it("draws the ring with its percentage and tooltip", () => {
    const out = html(100_000);
    expect(out).toContain("context-ring ok");
    expect(out).toContain("Context 40% used");
    expect(out).toContain("of 100,000 tokens");
  });
  it("draws nothing when the window is unknown", () => {
    expect(html(null)).toBe("");
  });
});

describe("R4/R5 follow-up: estimates are labelled", () => {
  it("the tooltip says the draft, images and reserve are estimates", () => {
    expect(ringTooltip(countContext(usage(10, 8192), "x", 0, "low")!)).toContain("estimates");
  });
  it("shows the ring's draft and image estimate as text in the open status menu", () => {
    const count = countContext(usage(1000, 8192), "hello!", 1, "low");
    const ring = renderToStaticMarkup(createElement(ContextRing, { count }));
    const lines = statusLines({ working: 0, monitor: null, airgap: null,
      usage: { used: 1000, window: 8192, percent: 12 }, onCompress: null, nextPrompt: nextPromptDetail(count) });
    const text = renderToStaticMarkup(createElement(StatusMenu, { lines, close: () => {} })).replace(/<[^>]+>/g, "");
    expect(ring).toContain("3,014 of 8,192");
    expect(text).toContain("Next prompt about 3,014 of 8,192 tokens");
    expect(text).toContain("draft 2 + images 1,500");
    expect(appSource).toContain("nextPrompt: nextPromptDetail(contextCount)");
    expect(appSource).toContain("contextCount={contextCount}");
    expect(nextPromptDetail(null)).toBeNull();
  });
});
