// @vitest-environment happy-dom
// The app was closed in the middle of a chat handoff (tracker #1994): the whole window says so at the next start.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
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

it("tells it again in a window that is opened again, until it is dismissed: with the records the app keeps on disk", async () => {
  // The main process's own store. By a name the type check does not follow: that code is the other package's.
  const store = "../../electron/src/handoff";
  const { dismiss, interrupted } = await import(/* @vite-ignore */ store) as {
    dismiss: (home: string, id: string) => Promise<void>; interrupted: (home: string) => Promise<unknown>;
  };
  const home = mkdtempSync(join(tmpdir(), "ragon-handoff-notice-"));
  const lines = ["If your pending changes are missing in /work, they are in its Git stash \"one\".", "All of them are in /other/chat.ragon-handoff."];
  lines.forEach((line, index) => {
    mkdirSync(join(home, `handoff-${index}`));
    writeFileSync(join(home, `handoff-${index}`, "interrupted.txt"), line);
  });
  window.electronBridge = {
    sendMessageFromView: async (sent: unknown) => {
      const { type, id, message } = sent as { type: string; id: string; message?: { id?: number; method: string } };
      if (type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (type === "handoff/interrupted") return interrupted(home);
      if (type === "handoff/dismiss") return dismiss(home, id);
      if (type !== "work/send" || message?.id === undefined) return null;
      const result = message.method === "config/read" ? { config: {} } : { data: [], nextCursor: null };
      queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id: message.id, result } } })));
      return undefined;
    },
  } as unknown as typeof window.electronBridge;
  const shown = () => [...host.querySelectorAll(".toast.kept")].map((toast) => toast.querySelector("span")!.textContent).sort();
  const reopen = async () => {
    act(() => root.unmount());
    root = createRoot(host);
    await act(async () => root.render(<App />));
  };
  const showing = (expected: string[]) => act(async () => { await vi.waitFor(() => expect(shown()).toEqual(expected)); });
  try {
    await reopen();
    await showing([lines[1], lines[0]]);
    await reopen();
    await showing([lines[1], lines[0]]);
    const first = [...host.querySelectorAll(".toast.kept")].find((toast) => toast.textContent!.includes(lines[0]))!;
    await act(async () => first.querySelector<HTMLElement>("button")!.click());
    expect(shown()).toEqual([lines[1]]);
    await vi.waitFor(() => expect(readdirSync(home)).toEqual(["handoff-1"]));
    await reopen();
    await showing([lines[1]]);
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
});
