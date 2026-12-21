// @vitest-environment happy-dom
/// <reference types="node" />
import { readFileSync } from "node:fs";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AdvisorAnswers } from "./AdvisorAnswers";
import { bridgeTransport, listenBridge } from "./bridge";
import { RpcClient } from "./rpc";
import { initialState, reduce, type Action } from "./store";
import { interruptTurn } from "./turns";
import type { Thread } from "./protocol/v2/Thread";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const threadId = "fixture-thread";
const turnId = "fixture-turn";
const runId = "fixture-hook";
const completeText = "Check the fixture input.\nUse the empty case first.";

async function start(surface: "web" | "desktop", streaming: boolean) {
  const panel = document.createElement("main");
  document.body.append(panel);
  const root = createRoot(panel);
  const thread = { id: threadId, turns: [], preview: "" } as unknown as Thread;
  let state = reduce(initialState, { type: "opened", thread });
  const dispatch = (action: Action) => {
    state = reduce(state, action);
    root.render(<AdvisorAnswers entries={state.threads[threadId].turns[0]?.advisor} />);
  };
  const client = new RpcClient(bridgeTransport);
  client.onAdvisorProgress = (progress) => dispatch({ type: "advisorProgress", progress });
  client.onNotification = (notification) => dispatch({ type: "notification", notification });
  const dispose = await listenBridge({ message: (message) => client.receive(message), stderr() {}, protocolError() {}, exit() {} });

  disposals.push(() => {
    dispose();
    act(() => root.unmount());
    panel.remove();
  });

  let socket: EventTarget | undefined;
  let producing = true;
  const received = vi.fn();
  const event = (message: object) => ({ channel: "work://message", payload: message });
  const pushFrame = (frame: object) => {
    socket?.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(frame) }));
  };
  const notify = (message: object) => {
    if (surface === "web") pushFrame({ event: event(message) });
    else window.dispatchEvent(new MessageEvent("message", { data: event(message) }));
  };
  const request = (frame: { type: string; message?: { id: number; method: string; params: object } }) => {
    if (frame.type === "work/send" && frame.message) {
      received(frame.message.method, frame.message.params);
      if (frame.message.method === "turn/interrupt") producing = false;
      notify({ id: frame.message.id, result: {} });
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
        request(message);
        pushFrame({ answer: call, result: null });
      }
    }
    const webBridge = readFileSync("../../ragon-rs/web/static/bridge.js", "utf8");
    new Function("WebSocket", webBridge)(FixtureSocket);
    await window.electronBridge!.sendMessageFromView({ type: "work/start" });
  } else {
    Object.defineProperty(window, "electronBridge", {
      configurable: true,
      value: { sendMessageFromView: async (message: Parameters<typeof request>[0]) => request(message) },
    });
  }

  const turn = { id: turnId, status: "inProgress", items: [], error: null };
  act(() => notify({ method: "turn/started", params: { threadId, turn } }));
  const partial = (text: string, thread = threadId) => notify({
    method: "advisor/progress", params: { threadId: thread, turnId, runId, text },
  });
  const step = (text: string) => {
    if (streaming && producing) partial(text);
  };
  return {
    panel, received, step, partial,
    finish: () => {
      if (!producing) return;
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
    stop: () => interruptTurn(client, dispatch, threadId, turnId),
  };
}

const disposals: (() => void)[] = [];
afterEach(() => {
  for (const dispose of disposals.splice(0)) dispose();
  Reflect.deleteProperty(window, "electronBridge");
  Reflect.deleteProperty(window, "ragonWindowType");
});

describe.each(["web", "desktop"] as const)("%s advisor", (surface) => {
  it("shows each partial snapshot while the fixture is still producing", async () => {
    const fixture = await start(surface, true);
    act(() => fixture.partial("other thread", "another-thread"));
    expect(fixture.panel.textContent).toBe("");
    act(() => fixture.step("Check"));
    expect(fixture.panel.querySelector(".advisor-answer-text")?.textContent).toBe("Check");
    act(() => fixture.step("Check the fixture input."));
    expect(fixture.panel.querySelector(".advisor-answer-text")?.textContent).toBe("Check the fixture input.");
    act(() => fixture.finish());
    expect(fixture.panel.querySelector(".advisor-answer-text")?.textContent).toBe(completeText);
    expect(fixture.panel.querySelectorAll(".advisor-answer-text")).toHaveLength(1);
  });

  it("interrupts the fixture and discards an already queued partial", async () => {
    const fixture = await start(surface, true);
    act(() => fixture.step("Check"));
    await act(async () => fixture.stop());
    expect(fixture.received).toHaveBeenCalledWith("turn/interrupt", { threadId, turnId });
    act(() => fixture.step("should never be emitted"));
    act(() => fixture.partial("already queued"));
    act(() => fixture.finish());
    expect(fixture.panel.textContent).toBe("");
  });

  it("shows only the whole answer with streaming off", async () => {
    const fixture = await start(surface, false);
    act(() => fixture.step("Check"));
    expect(fixture.panel.textContent).toBe("");
    act(() => fixture.finish());
    expect(fixture.panel.querySelector(".advisor-answer-text")?.textContent).toBe(completeText);
  });
});
