// @vitest-environment happy-dom
// Automations in Scheduled as the whole window shows them, with `[features] scheduled_view` on and off.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// App.tsx reads the kind of window once, when it is loaded.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
});
import { App } from "./App";
import { sampleAutomation, sampleRun } from "./automationsamples";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const THREAD = {
  id: "019a-thread-1", preview: "Audit", cwd: "/work/app", createdAt: 1, updatedAt: 1, name: "Audit", turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};
const RUN = sampleRun({ run_id: "run-1" });
const SKIPPED = sampleRun({ run_id: "run-2", state: "skipped", thread_id: null, worktree: null, branch: null, findings: false, error: "skipped 3 times in a row", final_message: null });

/** The main process and the app-server behind it; `asked` holds every `automations/request`, `replies` whole replies of the server. */
function fakeBridge(on: boolean, target: Record<string, unknown> | null = null, notRun?: string, replies: Record<string, object> = {}) {
  const asked: string[] = [];
  const answers: Record<string, unknown> = {
    "config/read": { config: on ? { features: { scheduled_view: true } } : {} },
    "configRequirements/read": { requirements: null },
    "thread/list": { data: [THREAD], nextCursor: null },
    "thread/resume": { thread: THREAD },
    "thread/read": { thread: THREAD },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "collaborationMode/list": { data: [] },
    "fs/readDirectory": { entries: [] },
  };
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown; method?: string; path?: string }) => {
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return target;
      if (message.type === "prefs/read") return { welcomed: true };
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type === "night/list") return { tasks: [], reports: [] };
      if (message.type === "night/status") return { timer: "off", window: null };
      if (message.type === "automations/request") {
        asked.push(`${message.method} ${message.path}`);
        if (message.path === "/api/automations") return { machine: "node-a", automations: [sampleAutomation({ id: "daily" })], not_run_here: notRun };
        if (message.path?.startsWith("/api/automations/runs/")) return message.method === "GET" ? { run_id: "run-1", branch: null, diff_stat: null, diff: null } : { run: { ...RUN, read: true } };
        return { runs: [RUN, SKIPPED], latest: null };
      }
      if (message.type === "work/send") {
        const request = message.message as { id?: number; method?: string };
        if (request.id === undefined || !request.method) return undefined;
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id: request.id, ...(replies[request.method!] ?? { result: answers[request.method!] ?? {} }) } } })));
        return undefined;
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;
  return asked;
}

let root: Root;
let box: HTMLDivElement;
beforeEach(() => {
  location.hash = "#work";
  box = document.body.appendChild(document.createElement("div"));
  root = createRoot(box);
});
afterEach(() => {
  act(() => root.unmount());
  box.remove();
  localStorage.clear();
  vi.restoreAllMocks();
});

const settle = () => act(async () => { for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setTimeout(resolve, 0)); });
const start = async () => { await act(async () => root.render(<App />)); await settle(); };
const link = async (automationRun: string | null) => {
  await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "link", payload: { cwd: null, thread: null, page: "night", automationRun } } })); });
  await settle();
};
const scheduled = () => box.querySelector('[aria-label="Scheduled"].page');
const banner = () => box.querySelector(".automation-run-banner");

describe("with scheduled_view off", () => {
  const onSystem = (words: string) => vi.spyOn(navigator, "userAgent", "get").mockReturnValue(`Mozilla/5.0 (${words}) AppleWebKit/537.36`);

  it("names the automations saved on a Mac, and says that nothing runs them (#1296)", async () => {
    onSystem("Macintosh; Intel Mac OS X 10_15_7");
    const asked = fakeBridge(false, null, "Scheduled automations run on Linux only.");
    await start();
    await link(null);
    expect(scheduled()?.textContent).toContain("Scheduled automations run on Linux only. Saved here: Task daily.");
    expect(asked).toEqual(["GET /api/automations"]);
  });

  it("opens Scheduled for either link, and asks nothing about automations", async () => {
    onSystem("X11; Linux x86_64");
    const asked = fakeBridge(false);
    await start();
    for (const run of [null, "run-1"]) {
      await link(run);
      expect(scheduled()).not.toBeNull();
      expect(box.querySelector(".automations")).toBeNull();
      expect(box.querySelector(".automation-form-card")).toBeNull();
    }
    expect(banner()).toBeNull();
    expect(asked).toEqual([]);
  });
});

describe("with scheduled_view on", () => {
  it("counts the unread runs on Scheduled, and opens the form for ragon://automations", async () => {
    const asked = fakeBridge(true);
    await start();
    expect(asked).toEqual(["GET /api/automations/runs?archived=false"]);
    expect(box.querySelector('[aria-label="2 new"]')).not.toBeNull();
    await link(null);
    expect(scheduled()?.querySelector(".automation-form-card")).not.toBeNull();
    expect(scheduled()?.textContent).toContain("Task daily");
  });

  // Bug #2655: through the window's own client: a reply without a result, a refusal, and no configuration.
  it("shows no permission for an answer that says nothing", async () => {
    const note = () => scheduled()!.querySelector('[aria-label="Unattended permissions"]')!.textContent!;
    for (const [method, reply] of [
      ["configRequirements/read", {}],
      ["configRequirements/read", { error: { code: -32601, message: "unknown" } }],
      ["config/read", {}],
      ["config/read", { result: null }],
      ["config/read", { error: { code: -32603, message: "no" } }],
    ] as const) {
      const replies: Record<string, object> = {};
      fakeBridge(true, null, undefined, replies);
      await start();
      replies[method] = reply;
      await link(null);
      const said = note();
      expect(said.includes("not known yet") || said.includes("will not fire"), `${method} ${JSON.stringify(reply)}: ${said}`).toBe(true);
      act(() => root.unmount());
      root = createRoot(box);
    }
    fakeBridge(true);
    await start();
    await link(null);
    expect(note()).toContain("approvals never");
    expect(note()).not.toContain("will not fire");
  });

  it("opens a run's thread in Work with what it left, and marks it read", async () => {
    const asked = fakeBridge(true);
    await start();
    await link("run-1");
    expect(scheduled()).toBeNull();
    expect(banner()?.textContent).toContain("Updated vulnerable crate versions.");
    expect(asked).toContain("POST /api/automations/runs/run-1/read");
  });

  it("opens a run without a thread in Scheduled, on its details", async () => {
    fakeBridge(true);
    await start();
    await link("run-2");
    expect(scheduled()?.querySelector(".automation-run-banner")?.textContent).toContain("skipped 3 times in a row");
  });

  it("opens the run a new window was opened for", async () => {
    fakeBridge(true, { cwd: null, thread: null, page: "night", automationRun: "run-1" });
    await start();
    expect(banner()?.textContent).toContain("Updated vulnerable crate versions.");
  });
});
