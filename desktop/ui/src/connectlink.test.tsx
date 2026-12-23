// @vitest-environment happy-dom
// The link a window was opened with, and the SSH hosts one can point at (tracker #1140): followed once, not again
// each time the agent's server is started again; a removed host can be shown again.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.hoisted(() => { window.ragonWindowType = "electron"; });

import { App } from "./App";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Sent = { type: string; alias?: string; choice?: string; message?: { id: number; method: string; params?: { threadId?: string } } };
type Host = { alias: string; enabled: boolean; removed?: true; endpoint: { hostname: string; user: string; port: string } | null };

const endpoint = { hostname: "box.example.invalid", user: "fixture", port: "22" };
const emit = (channel: string, payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel, payload } }));

/** The desktop app's main process, opened with `target`; what the page sent it. */
function desktop(target: object, hosts: Host[] = []): Sent[] {
  const sent: Sent[] = [];
  const all: Record<string, unknown> = {
    "thread/list": { data: [], nextCursor: null }, "permissionProfile/list": { data: [] }, "model/list": { data: [] }, "config/read": { config: {} },
    "configRequirements/read": { requirements: null }, "collaborationMode/list": { data: [] }, "fs/readDirectory": { entries: [] },
    "thread/resume": { thread: { id: "t1", preview: "Linked", name: null, cwd: "/scratch/fetcher", createdAt: 1, updatedAt: 1, turns: [], status: { type: "idle" }, source: "appServer" } },
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: Sent) => {
      sent.push(message);
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return target;
      if (message.type === "ssh/list") return hosts;
      if (message.type === "ssh/update") {
        const host = hosts.find((entry) => entry.alias === message.alias)!;
        if (message.choice === "removed") Object.assign(host, { enabled: false, removed: true, endpoint: null });
        if (message.choice === "listed") { delete host.removed; host.endpoint = endpoint; }
        return null;
      }
      if (message.type === "nodes/list") return { thisMachine: "client", nodes: [], rememberedAway: null, hint: null };
      if (message.type === "night/list") return { tasks: [], reports: [] };
      if (message.type === "night/every-list" || message.type === "mcpb/list" || message.type === "editors/list") return [];
      const request = message.message;
      if (message.type === "work/send" && request?.method && request.id !== undefined) queueMicrotask(() => emit("work://message", { id: request.id, result: all[request.method] ?? {} }));
      return null;
    },
  } as unknown as typeof window.electronBridge;
  return sent;
}

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  vi.unstubAllGlobals();
});

const settings = () => host.querySelector(".settings-view");
const button = (name: string) => [...document.querySelectorAll<HTMLButtonElement>("button")].find((entry) => (entry.getAttribute("aria-label") ?? entry.textContent) === name);
const press = (name: string) => act(async () => button(name)!.click());
const calls = (sent: Sent[], method: string) => sent.filter((entry) => entry.message?.method === method).length;
/** The agent's server stops and the user starts it again. */
async function startAgain(sent: Sent[]) {
  const before = calls(sent, "collaborationMode/list");
  await act(async () => { emit("work://exit", 1); });
  await press(button("Try again") ? "Try again" : "Start again");
  await vi.waitFor(() => expect(calls(sent, "collaborationMode/list")).toBeGreaterThan(before));
  await act(async () => { await new Promise((done) => setTimeout(done, 20)); });
}

describe("the link a window was opened with", () => {
  it("opens Settings once: closed, it stays closed when the server is started again", async () => {
    const sent = desktop({ cwd: null, page: "settings" });
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(settings()).not.toBeNull());
    await press("Back to the app");
    expect(settings()).toBeNull();
    await startAgain(sent);
    expect(settings()).toBeNull();
  });

  it("opens its chat once", async () => {
    const sent = desktop({ cwd: null, thread: "t1" });
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(calls(sent, "thread/resume")).toBe(1));
    await vi.waitFor(() => expect(host.querySelector(".composer textarea")).not.toBeNull());
    await startAgain(sent);
    expect(calls(sent, "thread/resume")).toBe(1);
  });
});

describe("Settings' SSH hosts", () => {
  it("offer a removed host again, not enabled, and read the list afresh for it", async () => {
    const sent = desktop({ cwd: null, page: "settings", settingsPage: "connections" }, [{ alias: "box", enabled: true, endpoint }]);
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(settings()).not.toBeNull());
    await vi.waitFor(() => expect(host.querySelector('[aria-label="SSH connections"]')).not.toBeNull());
    await press("Remove");
    expect(host.querySelector('[aria-label="SSH connections"]')).toBeNull();
    expect(host.querySelector('[aria-label="Removed hosts"]')?.textContent).toContain("box");
    await press("Show box again");
    expect(host.querySelector('[aria-label="Removed hosts"]')).toBeNull();
    expect(host.querySelector('[aria-label="SSH connections"] tbody')?.textContent).toContain("fixture@box.example.invalid");
    expect(button("Enable")?.disabled).toBe(false);
    expect(sent.filter((entry) => entry.type === "ssh/update").map((entry) => entry.choice)).toEqual(["removed", "listed"]);
  });
});
