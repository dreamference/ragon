// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { RemoteSessions } from "./RemoteSessions";
import type { RemoteSessionEvent } from "../../shared/remote-sessions";

const bridge = vi.hoisted(() => ({
  listener: null as ((event: RemoteSessionEvent) => void) | null,
  sessions: {
    status: vi.fn(async () => { throw new Error("off"); }),
    controllerStatus: vi.fn(async () => true),
    devices: vi.fn(async () => [{ id: "d1", name: "Studio" }]),
    claim: vi.fn(),
    open: vi.fn(async () => ({ device: { id: "d1", name: "Studio" }, threads: [{ id: "t1", name: "Remote work", status: { type: "idle" }, turns: [] }] })),
    resume: vi.fn(async () => ({ id: "t1", name: "Remote work", status: { type: "idle" }, turns: [] })),
    send: vi.fn(),
    close: vi.fn(async () => undefined),
  },
}));
vi.mock("./bridge", async (original) => ({
  ...await original<typeof import("./bridge")>(),
  remoteSessions: bridge.sessions,
  listenRemoteSession: (listener: (event: RemoteSessionEvent) => void) => {
    bridge.listener = listener;
    return () => { bridge.listener = null; };
  },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
const notice = vi.fn();
beforeEach(async () => {
  vi.clearAllMocks();
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  await act(async () => root.render(<RemoteSessions notice={notice} onClose={vi.fn()} />));
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const button = (label: string) => [...host.querySelectorAll("button")].find((entry) => entry.textContent === label)!;
const press = (label: string) => act(async () => button(label).click());
async function type(field: HTMLTextAreaElement | HTMLInputElement | HTMLSelectElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, value);
    field.dispatchEvent(new Event(field instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}
const message = () => host.querySelector("textarea")!;
/** Opens the chat on the other computer and sends "first"; the answer waits for the test. */
async function sendFirst() {
  let answer!: { resolve: (value: null) => void; reject: (error: Error) => void };
  bridge.sessions.send.mockImplementation(() => new Promise((resolve, reject) => { answer = { resolve, reject }; }));
  await press("Show paired devices");
  await press("Studio");
  await type(host.querySelector("select")!, "t1");
  await type(message(), "first");
  await press("Send");
  expect(bridge.sessions.send).toHaveBeenCalledWith("t1", null, "first");
  return answer;
}

it("keeps the next message typed while the one before it is being sent", async () => {
  const answer = await sendFirst();
  expect(message().value).toBe("");
  await type(message(), "first, and then more");
  await act(async () => answer.resolve(null));
  expect(message().value).toBe("first, and then more");
  expect(notice).not.toHaveBeenCalled();
});

it("gives a message back when it could not be sent, before the one typed since", async () => {
  const answer = await sendFirst();
  await type(message(), "second");
  await act(async () => answer.reject(new Error("offline")));
  expect(message().value).toBe("first\nsecond");
  expect(notice).toHaveBeenCalledOnce();
});

it("does not carry a failed message over to the next computer", async () => {
  const answer = await sendFirst();
  await act(async () => bridge.listener!({ closed: true }));
  await act(async () => answer.reject(new Error("closed")));
  await press("Show paired devices");
  await press("Studio");
  await type(host.querySelector("select")!, "t1");
  expect(message().value).toBe("");
});

it("keeps a pairing code typed while the one before it is claimed", async () => {
  let claimed!: (value: null) => void;
  bridge.sessions.claim.mockImplementation(() => new Promise((resolve) => { claimed = resolve; }));
  const code = host.querySelector("input")!;
  await type(code, "ABCD-2345");
  await press("Pair device");
  await type(code, "EFGH-6789");
  await act(async () => claimed(null));
  expect(code.value).toBe("EFGH-6789");
});

it("says to pair again when the sign-in it was opened with was replaced", async () => {
  await act(async () => bridge.listener!({ closed: true, replaced: true }));
  expect(host.querySelector("[role=status]")!.textContent).toMatch(/Pair the device again/);
  await act(async () => bridge.listener!({ closed: true }));
  expect(host.querySelector("[role=status]")!.textContent).toBe("The remote connection closed.");
});

it("says that the turn waits for an approval or an answer on the other computer, while it does (#1188)", async () => {
  await press("Show paired devices");
  await press("Studio");
  await type(host.querySelector("select")!, "t1");
  const says = () => [...host.querySelectorAll('[role="status"]')].map((entry) => entry.textContent);
  const status = (activeFlags: string[], threadId = "t1") => act(async () => bridge.listener!({
    notification: { method: "thread/status/changed", params: { threadId, status: { type: "active", activeFlags } } },
  } as RemoteSessionEvent));
  expect(says()).toEqual([]);
  await status(["waitingOnApproval"]);
  expect(says()).toEqual(["Waiting for approval on Studio: answer it there."]);
  await status(["waitingOnUserInput"]);
  expect(says()).toEqual(["Waiting for an answer on Studio: give it there."]);
  await status([]);
  expect(says()).toEqual([]);
});
