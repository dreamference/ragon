// @vitest-environment happy-dom
// The update notice (tracker #3409), the window's half: when the main process tells the window that a newer Ragon is out
// (the `update_version` of `work/start`, or a later `desktop/update` message) the window says which version and the
// command that updates it, and its button copies that command. The main process's half, from the line the server writes
// to those two, is electron/src/server.test.ts ("tells the window ...").
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string };
const answers: Record<string, unknown> = {
  "thread/list": { data: [], nextCursor: null }, "permissionProfile/list": { data: [] }, "model/list": { data: [] }, "config/read": { config: {} },
  "configRequirements/read": { requirements: null }, "collaborationMode/list": { data: [] }, "fs/readDirectory": { entries: [] },
};

let host: HTMLDivElement;
let root: Root;
const copied: string[] = [];
beforeEach(() => {
  localStorage.clear();
  window.location.hash = "";
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async (text: string) => void copied.push(text) } });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  copied.length = 0;
  delete window.electronBridge;
  delete window.ragonWindowType;
  vi.unstubAllGlobals();
});

/** The desktop window whose main process answers `work/start` with `started`; returns what the page asked the server. */
function desktop(started: Record<string, unknown>) {
  const requests: Request[] = [];
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown }) => {
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask", ...started };
      if (message.type === "work/target") return { cwd: null };
      if (message.type === "work/send") {
        const request = message.message as Request;
        if (request.id === undefined || !request.method) return undefined;
        requests.push(request);
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id: request.id, result: answers[request.method] ?? {} } } })));
        return undefined;
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;
  return requests;
}
/** The page module reads the window's kind once, when it loads: load it after the window says it is the desktop's. */
const open = async () => {
  vi.resetModules();
  const { App } = await import("./App");
  await act(async () => root.render(<App />));
};

describe("the update notice", { timeout: 60_000 }, () => {
  it("names the newer version and the `ragon update` command from the start answer, and its button copies the command", async () => {
    const requests = desktop({ update_version: "9.9.9" });
    await open();
    await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/list"));
    const notice = host.querySelector(".restore-notice")!;
    expect(notice.textContent).toContain("Ragon 9.9.9 is available. Quit Ragon, then run ragon update in a terminal.");
    expect(notice.querySelector("code")!.textContent).toBe("ragon update");
    await act(async () => notice.querySelector<HTMLButtonElement>("button")!.click());
    await vi.waitFor(() => expect(copied).toEqual(["ragon update"]));
  });

  it("shows it too when the server's line arrives after the window started, and not before", async () => {
    const requests = desktop({});
    await open();
    await vi.waitFor(() => expect(requests.map((request) => request.method)).toContain("thread/list"));
    expect(host.querySelector(".restore-notice")).toBeNull();
    await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "desktop/update", payload: "9.10.0" } })); });
    expect(host.querySelector(".restore-notice")!.textContent).toContain("Ragon 9.10.0 is available.");
  });
});
