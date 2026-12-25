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
        if (type === "handoff/interrupted") return told;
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
