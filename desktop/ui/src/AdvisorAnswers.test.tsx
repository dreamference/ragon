// @vitest-environment happy-dom
/// <reference types="node" />
import { readFileSync } from "node:fs";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Thread } from "./protocol/v2/Thread";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const threadId = "fixture-thread";
const turnId = "fixture-turn";
const runId = "fixture-hook";
const completeText = "Check the fixture input.\nUse the empty case first.";

const childId = "fixture-child";

function makeThread(id: string, parentThreadId: string | null = null): Thread {
  return {
    id, parentThreadId, sessionId: id, preview: id, cwd: "/workspace/fixture", turns: [],
    forkedFromId: null, environments: null, extra: null, ephemeral: false, section: null,
    sectionEnteredAt: null, projectId: null, historyMode: "paginated", modelProvider: "ragon",
    model: null, reasoningEffort: null, createdAt: 1, updatedAt: 1, recencyAt: null,
    status: { type: "idle" }, path: null, cliVersion: "fixture", originator: null,
    source: "appServer", canAcceptDirectInput: null, threadSource: null, agentNickname: null,
    agentRole: null, gitInfo: null, name: null, daybreakEnabled: null,
  };
}

async function start(surface: "web" | "desktop") {
  const panel = document.createElement("main");
  document.body.append(panel);
  const root = createRoot(panel);
  const thread = makeThread(threadId);
  const child = makeThread(childId, threadId);
  window.location.hash = "#work";

  disposals.push(() => {
    act(() => root.unmount());
    panel.remove();
  });

  let socket: EventTarget | undefined;
  const stopped = new Set<string>();
  const received = vi.fn();
  const event = (message: object) => ({ channel: "work://message", payload: message });
  const pushFrame = (frame: object) => {
    socket?.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(frame) }));
  };
  const notify = (message: object) => {
    if (surface === "web") pushFrame({ event: event(message) });
    else window.dispatchEvent(new MessageEvent("message", { data: event(message) }));
  };
  const request = (frame: { type: string; message?: { id?: number; method: string; params?: { threadId?: string } } }) => {
    switch (frame.type) {
      case "work/start": return { served_model: "fixture" };
      case "work/target": return { thread: threadId, cwd: thread.cwd };
      case "work/airgapped": return { level: "off", source: "fixture" };
      case "env/list": return { found: [], problems: [] };
      case "terminal/list": return [];
      case "work/send": {
        const message = frame.message!;
        if (message.id === undefined) return null;
        received(message.method, message.params);
        const id = message.params?.threadId ?? threadId;
        if (message.method === "turn/interrupt") stopped.add(id);
        const result = message.method === "thread/list" ? { data: [thread, child] }
          : message.method === "thread/resume" || message.method === "thread/read"
            ? { thread: id === childId ? child : thread }
            : { data: [] };
        notify({ id: message.id, result });
        return null;
      }
      default: return null;
    }
  };

  if (surface === "web") {
    class FixtureSocket extends EventTarget {
      static OPEN = 1;
      readyState = FixtureSocket.OPEN;
      constructor() {
        super();
        socket = this;
      }
      send(data: string) {
        const { call, message } = JSON.parse(data);
        pushFrame({ answer: call, result: request(message) });
      }
    }
    const webBridge = readFileSync("../../ragon-rs/web/static/bridge.js", "utf8");
    new Function("WebSocket", webBridge)(FixtureSocket);

  } else {
    window.ragonWindowType = "electron";
    Object.defineProperty(window, "electronBridge", {
      configurable: true,
      value: { sendMessageFromView: async (message: Parameters<typeof request>[0]) => request(message) },
    });
  }

  vi.stubGlobal("fetch", vi.fn(async () => new Response(null, { status: 404 })));
  vi.resetModules();
  const { App } = await import("./App");
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(received).toHaveBeenCalledWith(
    "thread/resume", expect.objectContaining({ threadId }),
  ));

  const turn = { id: turnId, status: "inProgress", items: [], error: null };
  const begin = (id: string) => notify({ method: "turn/started", params: { threadId: id, turn } });
  act(() => begin(threadId));
  const partial = (text: string, id = threadId) => notify({
    method: "advisor/progress", params: { threadId: id, turnId, runId, text },
  });

  return {
    panel, received, begin, partial,
    step: (text: string, id = threadId) => {
      if (!stopped.has(id)) partial(text, id);
    },
    finish: () => {
      if (stopped.has(threadId)) return;
      notify({
        method: "hook/completed",
        params: {
          threadId, turnId,
          run: { id: runId, statusMessage: "Advisor on fixture is reviewing (up to 1 min)", entries: [{
            kind: "context", text: "Advisor finding about your task. Check it against the code; you may reject it.\n" + completeText,
          }] },
        },
      });
      notify({ method: "turn/completed", params: { threadId, turn: { ...turn, status: "completed" } } });
    },
    // The advisor's Stop hook, which has the same run id each time it runs in a turn.
    hook: (method: "hook/started" | "hook/completed", startedAt: number, text?: string) => notify({
      method,
      params: {
        threadId, turnId,
        run: { id: runId, startedAt, statusMessage: "Advisor on fixture is reviewing (up to 1 min)", entries: text ? [{
          kind: "feedback", text: "Advisor finding about your task. Check it against the code; you may reject it.\n" + text,
        }] : [] },
      },
    }),
    end: () => notify({ method: "turn/completed", params: { threadId, turn: { ...turn, status: "completed" } } }),
    answers: () => [...panel.querySelectorAll(".advisor-answer-text")].map((node) => node.textContent),
    answer: () => panel.querySelector(".advisor-answer-text")?.textContent,
  };
}

const disposals: (() => void)[] = [];
// The first import transforms the whole app, which on a busy machine takes longer than one test may.
beforeAll(async () => { await import("./App"); }, 60_000);
afterEach(() => {
  for (const dispose of disposals.splice(0)) dispose();
  Reflect.deleteProperty(window, "electronBridge");
  Reflect.deleteProperty(window, "ragonWindowType");
  window.location.hash = "";
  vi.unstubAllGlobals();
});

describe.each(["web", "desktop"] as const)("%s advisor", (surface) => {
  it("shows each partial snapshot while the hook is active", async () => {
    const fixture = await start(surface);
    act(() => fixture.partial("other thread", "another-thread"));
    act(() => fixture.partial("   "));
    expect(fixture.answer()).toBeUndefined();
    act(() => fixture.step("Check"));
    expect(fixture.answer()).toBe("Check");
    act(() => fixture.step("Check the fixture input."));
    expect(fixture.answer()).toBe("Check the fixture input.");
    act(() => fixture.finish());
    expect(fixture.answer()).toBe(completeText);
    expect(fixture.panel.querySelectorAll(".advisor-answer-text")).toHaveLength(1);
  });

  it("interrupts from the composer and discards an already queued partial", async () => {
    const fixture = await start(surface);
    act(() => fixture.step("Check"));
    expect(fixture.answer()).toBe("Check");
    const stop = fixture.panel.querySelector<HTMLButtonElement>('button[aria-label="Stop"]');
    expect(stop).not.toBeNull();
    await act(async () => stop!.click());
    expect(fixture.received).toHaveBeenCalledWith("turn/interrupt", { threadId, turnId });
    act(() => fixture.step("should never be emitted"));
    act(() => fixture.partial("already queued"));
    act(() => fixture.finish());
    expect(fixture.answer()).toBeUndefined();
  });

  it("interrupts a subagent from the parent and discards its queued partial", async () => {
    const fixture = await start(surface);
    act(() => fixture.begin(childId));
    act(() => fixture.step("Child preview", childId));
    const agent = fixture.panel.querySelector(".subagent");
    const stop = agent?.querySelector<HTMLButtonElement>("button.danger");
    expect(stop).toBeTruthy();
    await act(async () => stop!.click());
    expect(fixture.received).toHaveBeenCalledWith("turn/interrupt", { threadId: childId, turnId });
    act(() => fixture.partial("queued subagent preview", childId));
    const open = agent!.querySelector<HTMLButtonElement>("button:not(.danger)")!;
    fixture.received.mockClear();
    await act(async () => open.click());
    expect(fixture.received).toHaveBeenCalledWith("thread/resume", expect.objectContaining({ threadId: childId }));
    expect(fixture.answer()).toBeUndefined();
  });

  it("shows the whole answer when the server sends no previews", async () => {
    const fixture = await start(surface);
    expect(fixture.answer()).toBeUndefined();
    act(() => fixture.finish());
    expect(fixture.answer()).toBe(completeText);
  });

  it("keeps the answer when the turn stops a second time and the advisor has nothing to add", async () => {
    const fixture = await start(surface);
    act(() => fixture.hook("hook/started", 10));
    act(() => fixture.partial("Revise: the empty"));
    act(() => fixture.hook("hook/completed", 10, "Revise: the empty case fails."));
    expect(fixture.answers()).toEqual(["Revise: the empty case fails."]);
    act(() => fixture.hook("hook/started", 20));
    act(() => fixture.partial("Looks"));
    act(() => fixture.hook("hook/completed", 20));
    expect(fixture.answers()).toEqual(["Revise: the empty case fails."]);
    act(() => fixture.partial("late preview of the second run"));
    expect(fixture.answers()).toEqual(["Revise: the empty case fails."]);
    act(() => fixture.end());
    expect(fixture.answers()).toEqual(["Revise: the empty case fails."]);
  });

  it("shows a second consult's preview and answer beside the first", async () => {
    const fixture = await start(surface);
    act(() => fixture.hook("hook/started", 10));
    act(() => fixture.hook("hook/completed", 10, "First finding."));
    act(() => fixture.partial("late preview of the first run"));
    expect(fixture.answers()).toEqual(["First finding."]);
    act(() => fixture.hook("hook/started", 20));
    act(() => fixture.partial("Second"));
    act(() => fixture.partial("Second fin"));
    expect(fixture.answers()).toEqual(["First finding.", "Second fin"]);
    act(() => fixture.hook("hook/completed", 21, "Second finding."));
    expect(fixture.answers()).toEqual(["First finding.", "Second finding."]);
    act(() => fixture.hook("hook/completed", 21, "Second finding."));
    expect(fixture.answers()).toEqual(["First finding.", "Second finding."]);
  });
});
