// The Work window's preload (preload.ts): what it exposes to the page and how it forwards messages.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CHANNEL_CHUNK_ACK, CHANNEL_FOR_VIEW, CHANNEL_FROM_VIEW, FAILED, chunked } from "./api";

type Handler = (event: unknown, data: unknown) => void;
type Bridge = { sendMessageFromView(message: unknown): Promise<unknown>; pathForFile(file: File): string };

const mocks = vi.hoisted(() => ({
  exposed: {} as Record<string, unknown>,
  handlers: new Map<string, Handler>(),
  invoke: vi.fn(),
  send: vi.fn(),
  pathFor: vi.fn(),
}));

vi.mock("electron", () => ({
  contextBridge: { exposeInMainWorld: (name: string, value: unknown) => void (mocks.exposed[name] = value) },
  ipcRenderer: { on: (channel: string, handler: Handler) => void mocks.handlers.set(channel, handler), invoke: mocks.invoke, send: mocks.send },
  webUtils: { getPathForFile: mocks.pathFor },
}));

class FakeMessageEvent {
  constructor(readonly type: string, readonly init: { data: unknown; origin: string }) {}
}

const dispatched: FakeMessageEvent[] = [];
const doc: { documentElement: { dataset: Record<string, string> } | null; addEventListener: ReturnType<typeof vi.fn> } = {
  documentElement: { dataset: {} },
  addEventListener: vi.fn(),
};

async function load(argv: string[] = ["node"]): Promise<Bridge> {
  vi.resetModules();
  vi.stubGlobal("process", { ...process, argv });
  await import("./preload");
  return mocks.exposed.electronBridge as Bridge;
}

beforeEach(() => {
  mocks.exposed = {};
  mocks.handlers.clear();
  mocks.invoke.mockReset();
  mocks.send.mockReset();
  mocks.pathFor.mockReset();
  dispatched.length = 0;
  doc.documentElement = { dataset: {} };
  doc.addEventListener.mockReset();
  vi.stubGlobal("MessageEvent", FakeMessageEvent);
  vi.stubGlobal("window", { dispatchEvent: (event: FakeMessageEvent) => void dispatched.push(event) });
  vi.stubGlobal("document", doc);
});
afterEach(() => vi.unstubAllGlobals());

describe("preload", () => {
  it("exposes the bridge and the window type", async () => {
    await load();
    expect(Object.keys(mocks.exposed).sort()).toEqual(["electronBridge", "ragonWindowType"]);
    expect(mocks.exposed.ragonWindowType).toBe("electron");
  });

  it("resolves with the answer of a small message", async () => {
    mocks.invoke.mockResolvedValue({ ok: 1 });
    const bridge = await load();
    await expect(bridge.sendMessageFromView({ type: "work/start" })).resolves.toEqual({ ok: 1 });
    expect(mocks.invoke).toHaveBeenCalledWith(CHANNEL_FROM_VIEW, { type: "work/start" });
  });

  it("throws a refusal and sends a large message in pieces", async () => {
    mocks.invoke.mockResolvedValue({ [FAILED]: "stopped" });
    const bridge = await load();
    await expect(bridge.sendMessageFromView("x")).rejects.toThrow("stopped");
    mocks.invoke.mockReset().mockResolvedValue(null);
    const big = "a".repeat((1 << 20) + 10);
    await bridge.sendMessageFromView(big);
    expect(mocks.invoke).toHaveBeenCalledTimes(chunked(big).length);
    expect(mocks.invoke.mock.calls.length).toBeGreaterThan(1);
  });

  it("returns the path of a file, or an empty string when it has none", async () => {
    const bridge = await load();
    const file = {} as File;
    mocks.pathFor.mockReturnValueOnce("/tmp/a.png");
    expect(bridge.pathForFile(file)).toBe("/tmp/a.png");
    mocks.pathFor.mockImplementationOnce(() => {
      throw new Error("no path");
    });
    expect(bridge.pathForFile(file)).toBe("");
  });

  it("re-dispatches incoming messages and reassembles chunks with acknowledgements", async () => {
    await load();
    const handler = mocks.handlers.get(CHANNEL_FOR_VIEW);
    handler?.({}, { hello: "world" });
    expect(dispatched[0]?.init).toEqual({ data: { hello: "world" }, origin: "ragon-desktop" });
    const pieces = chunked("b".repeat((1 << 20) + 10));
    pieces.forEach((piece) => handler?.({}, piece));
    expect(mocks.send).toHaveBeenCalledTimes(pieces.length);
    expect(mocks.send.mock.calls[0]?.[0]).toBe(CHANNEL_CHUNK_ACK);
    expect(dispatched).toHaveLength(2);
    expect(dispatched[1]?.init.data).toBe("b".repeat((1 << 20) + 10));
  });

  it("sets the theme from argv, defaults to light, and waits for the document when missing", async () => {
    await load(["node", "--ragon-theme=dark"]);
    expect(doc.documentElement?.dataset.theme).toBe("dark");
    doc.documentElement = null;
    await load();
    expect(doc.addEventListener).toHaveBeenCalledWith("DOMContentLoaded", expect.any(Function), { once: true });
    doc.documentElement = { dataset: {} };
    (doc.addEventListener.mock.calls[0]?.[1] as () => void)();
    expect(doc.documentElement.dataset.theme).toBe("light");
  });
});
