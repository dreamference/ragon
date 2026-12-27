// @vitest-environment happy-dom
// The whole window on a chat with a file change whose entry names no operation (tracker #3967): the entry
// is drawn as a change of unknown kind, and everything around it stays.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { App } from "./App";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id?: number; method?: string };

const ANSWER = { id: "item-1", type: "agentMessage", text: "The answer above the change." };
const change = (id: string, changes: unknown[]) => ({ id, type: "fileChange", status: "completed", changes });
const THREAD = {
  id: "thread-1", preview: "Change a file", cwd: "/work/project", createdAt: 1, updatedAt: 1, name: null,
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
  turns: [{ id: "turn-1", status: "inProgress", error: null, items: [ANSWER] }],
};

let host: HTMLDivElement;
let root: Root;
const say = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));

beforeEach(async () => {
  localStorage.clear();
  window.location.hash = "#work";
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  const answers: Record<string, unknown> = {
    "thread/resume": { thread: THREAD }, "thread/list": { data: [], nextCursor: null }, "permissionProfile/list": { data: [] },
    "model/list": { data: [] }, "config/read": { config: {} }, "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] }, "fs/readDirectory": { entries: [] },
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (sent: { type: string; message?: unknown }) => {
      if (sent.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (sent.type === "work/target") return { cwd: null, thread: "thread-1" };
      const request = sent.message as Request | undefined;
      if (sent.type !== "work/send" || request?.id === undefined || !request.method) return null;
      queueMicrotask(() => say({ id: request.id, result: answers[request.method!] ?? {} }));
      return undefined;
    },
  } as unknown as typeof window.electronBridge;
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(host.textContent).toContain(ANSWER.text));
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  window.location.hash = "";
  delete window.electronBridge;
  delete window.ragonWindowType;
  vi.unstubAllGlobals();
});

it("shows an entry without an operation as a change of unknown kind, and the rest of the window", async () => {
  await act(async () => say({
    method: "item/started",
    params: { threadId: "thread-1", turnId: "turn-1", startedAtMs: 0, item: change("item-2", [{ path: "src/odd.ts" }, { path: "src/new.ts", kind: { type: "add" }, diff: "one\n" }]) },
  }));
  const entries = [...host.querySelectorAll(".item.files summary")].map((entry) => entry.textContent);
  expect(entries).toHaveLength(2);
  expect(entries[0]).toMatch(/^Changed src\/odd\.ts/);
  expect(entries[1]).toMatch(/^Added src\/new\.ts/);
  expect(host.textContent).toContain(ANSWER.text);
  expect(host.querySelector(".composer textarea")).not.toBeNull();
});
