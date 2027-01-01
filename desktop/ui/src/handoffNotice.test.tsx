// @vitest-environment happy-dom
// The app was closed in the middle of a chat handoff (tracker #1994): the whole window says so at the next start.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

// Before App is imported: which window this is, is read once.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
});

import { App } from "./App";

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
});

it("shows what the main process tells of a handoff that was interrupted, and nothing without one", async () => {
  const line = "Ragon closed in the middle of a chat handoff to /work.";
  for (const told of [[], [line]]) {
    const asked: string[] = [];
    window.electronBridge = {
      sendMessageFromView: async (sent: unknown) => {
        const { type, message } = sent as { type: string; message?: { id?: number; method: string } };
        asked.push(type);
        if (type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        if (type === "handoff/interrupted") return told.map((text) => ({ id: "handoff-a", text }));
        if (type !== "work/send" || message?.id === undefined) return null;
        const result = message.method === "config/read" ? { config: {} } : { data: [], nextCursor: null };
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id: message.id, result } } })));
        return undefined;
      },
    } as unknown as typeof window.electronBridge;
    await act(async () => root.render(<App />));
    await act(async () => { await vi.waitFor(() => expect(asked).toContain("handoff/enabled")); });
    if (told.length) await vi.waitFor(() => expect(host.textContent).toContain(line));
    else expect(host.textContent).not.toContain("handoff");
    act(() => root.unmount());
    root = createRoot(host);
  }
});

it("keeps the line until the person dismisses it, however long and whatever else is said", async () => {
  const lines = ["Ragon closed while it saved a chat handoff from /work.", "Ragon closed in the middle of a chat handoff to /other."];
  const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
  let told = lines.map((text, index) => ({ id: `handoff-${index}`, text }));
  window.electronBridge = {
    sendMessageFromView: async (sent: unknown) => {
      const { type, id, message } = sent as { type: string; id?: string; message?: { id?: number; method: string } };
      if (type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (type === "handoff/interrupted") return told;
      if (type === "handoff/dismiss") { told = told.filter((each) => each.id !== id); return undefined; }
      if (type !== "work/send" || message?.id === undefined) return null;
      const result = message.method === "config/read" ? { config: {} } : { data: [], nextCursor: null };
      queueMicrotask(() => say({ id: message.id, result }));
      return undefined;
    },
  } as unknown as typeof window.electronBridge;
  const shown = () => [...host.querySelectorAll(".toast")].filter((toast) => toast.textContent!.includes("handoff"));
  vi.useFakeTimers();
  try {
    await act(async () => root.render(<App />));
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(shown()).toHaveLength(2);
    // Six other notices, past the five the window keeps, and more than the 15 seconds a toast stays.
    for (let each = 0; each < 6; each++) await act(async () => say({ method: "warning", params: { threadId: null, message: `Warning ${each}` } }));
    await act(async () => { await vi.advanceTimersByTimeAsync(60_000); });
    expect(shown().map((toast) => toast.querySelector("span")?.textContent)).toEqual(lines);
    // A click on the text, as when it is marked to be copied, is not a dismissal.
    await act(async () => shown()[0].querySelector<HTMLElement>("span")!.click());
    expect(shown()).toHaveLength(2);
    await act(async () => shown()[0].querySelector<HTMLElement>("button")!.click());
    expect(shown().map((toast) => toast.querySelector("span")?.textContent)).toEqual([lines[1]]);
    expect(told.map(({ text }) => text)).toEqual([lines[1]]);
  } finally {
    vi.useRealTimers();
  }
});

it("shows each again in a window that is opened again, until it is dismissed", async () => {
  // What the main process keeps (desktop/electron/src/main-router.test.ts runs its own store the same way).
  let kept = [{ id: "handoff-a", text: "Ragon closed: the changes are in the Git stash \"one\"." }, { id: "handoff-b", text: "Ragon closed: all of them are in /other/chat.ragon-handoff." }];
  const [first, second] = kept.map(({ text }) => text);
  window.electronBridge = {
    sendMessageFromView: async (sent: unknown) => {
      const { type, id, message } = sent as { type: string; id?: string; message?: { id?: number; method: string } };
      if (type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (type === "handoff/interrupted") return kept;
      if (type === "handoff/dismiss") { kept = kept.filter((each) => each.id !== id); return undefined; }
      if (type !== "work/send" || message?.id === undefined) return null;
      const result = message.method === "config/read" ? { config: {} } : { data: [], nextCursor: null };
      queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id: message.id, result } } })));
      return undefined;
    },
  } as unknown as typeof window.electronBridge;
  const shown = () => [...host.querySelectorAll(".toast.kept span")].map((line) => line.textContent);
  const dismissFirst = () => act(async () => host.querySelector<HTMLElement>(".toast.kept button")!.click());
  let opened = 0;
  vi.useFakeTimers();
  try {
    for (const expected of [[first, second], [first, second], [second], []]) {
      act(() => root.unmount());
      root = createRoot(host);
      await act(async () => root.render(<App />));
      await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
      expect(shown()).toEqual(expected);
      // Closed once without a dismissal; from the second time on, one is dismissed each time.
      if (expected.length === 2 && opened++ === 0) continue;
      if (expected.length) await dismissFirst();
    }
  } finally {
    vi.useRealTimers();
  }
});

it.fails("keeps a notice on dismissal failure and removes it on confirmation from another window (#4518)", async () => {
  const first = { id: "handoff-first", text: "First interrupted handoff" };
  const second = { id: "handoff-second", text: "Second interrupted handoff" };
  const shown = () => [...host.querySelectorAll(".toast.kept span")].map((line) => line.textContent);
  const event = (id: string) => window.dispatchEvent(new MessageEvent("message", {
    origin: "ragon-desktop", data: { channel: "handoff/dismissed", payload: id },
  }));
  let replyToRead!: (value: typeof first[]) => void;
  const pending = new Promise<typeof first[]>((resolve) => { replyToRead = resolve; });
  const failure = "Could not dismiss this notice";
  window.electronBridge = {
    sendMessageFromView: async (sent: unknown) => {
      const { type, message } = sent as { type: string; message?: { id?: number; method: string } };
      if (type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (type === "handoff/interrupted") return pending;
      if (type === "handoff/dismiss") throw new Error(failure);
      if (type !== "work/send" || message?.id === undefined) return null;
      const result = message.method === "config/read" ? { config: {} } : { data: [], nextCursor: null };
      queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id: message.id, result } } })));
      return undefined;
    },
  } as unknown as typeof window.electronBridge;
  vi.useFakeTimers();
  try {
    await act(async () => root.render(<App />));
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    await act(async () => { event(first.id); replyToRead([first, second]); });
    expect(shown()).toEqual([second.text]);

    await act(async () => host.querySelector<HTMLElement>(".toast.kept button")!.click());
    expect(shown()).toEqual([second.text]);
    expect(host.textContent).toContain(failure);

    await act(async () => { event(second.id); });
    expect(shown()).toEqual([]);
    expect(host.textContent).toContain(failure);
  } finally {
    vi.useRealTimers();
  }
});
