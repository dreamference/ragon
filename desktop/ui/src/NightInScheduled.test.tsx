// @vitest-environment happy-dom
// Night Shift's results as runs in Scheduled (`[features] night_in_scheduled`, with `scheduled_view`), in the whole window.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// App.tsx reads the kind of window once, when it is loaded.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
});
import { App } from "./App";
import type { AutomationRun } from "./automations";
import { sampleRun } from "./automationsamples";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const FIRST = "20261106-2300-aaa";
const SECOND = "20261107-2300-bbb";
const ENDED = Date.parse("2026-11-07T03:00:00Z");
const night = (task: string, words: string, over: Partial<AutomationRun> = {}) => sampleRun({
  run_id: `night-${task}`, automation_id: "night-shift", night_task_id: task, night_task: `${words}\nIn detail.`, night_repo: "/work/shop",
  thread_id: "019a-night-1", worktree: null, branch: `night/${task}`, final_message: `Result of ${words}.`, ended_at_ms: ENDED, ...over,
});
const entry = (id: string, words: string) => ({ id, repo: "/work/shop", task: `${words}\nIn detail.`, test: null, status: "done", branch: `night/${id}`, at: "2026-11-07T03:00:00Z" });

interface Sent { type: string; message?: unknown; method?: string; path?: string; body?: { value?: boolean; cwd?: string }; values?: Record<string, unknown>; id?: string }

/** What a repeating automation leaves when it queues a task: a kept run that names the task, without its result. */
const queued = (task: string) => sampleRun({
  run_id: `run-${task}`, automation_id: "weekly-check", night_task_id: task, night_task: "Fix the cart", night_repo: "/work/shop",
  thread_id: null, worktree: null, branch: null, final_message: `Queued ${task} on branch night/${task}.`, findings: false, archived: true, ended_at_ms: ENDED,
});

/** The main process, `ragon web` and the app-server behind the window. `down`: `ragon web` does not answer. */
function fakeBridge(features: Record<string, boolean>, saved: Record<string, unknown> = {}) {
  const state = {
    runs: [night(FIRST, "Fix the cart"), night(SECOND, "Sort the logs")],
    prefs: { welcomed: true, ...saved } as Record<string, unknown>,
    asked: [] as string[],
    bodies: [] as unknown[],
    down: false,
  };
  const answers: Record<string, unknown> = {
    "config/read": { config: { features } }, "configRequirements/read": { requirements: null }, "thread/list": { data: [], nextCursor: null },
    "permissionProfile/list": { data: [] }, "model/list": { data: [] }, "collaborationMode/list": { data: [] }, "fs/readDirectory": { entries: [] },
  };
  window.electronBridge = {
    sendMessageFromView: async (message: Sent) => {
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "prefs/read") return state.prefs;
      if (message.type === "prefs/write") return (state.prefs = { ...state.prefs, ...message.values });
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type === "night/list") return { tasks: [entry(FIRST, "Fix the cart"), entry(SECOND, "Sort the logs")], reports: [] };
      if (message.type === "night/status") return { timer: "off", window: null };
      if (message.type === "night/details") return { result: "Kept result", diff: null, transcript: "said by the agent", session: "019a-night-1" };
      if (message.type === "automations/request") {
        const route = message.path ?? "";
        state.asked.push(`${message.method} ${route}`);
        if (route === "/api/automations") return { machine: "node-a", automations: [] };
        if (state.down) throw new Error("Automation runs need ragon web on this machine: start it with `ragon web`.");
        const act = /^\/api\/automations\/runs\/([^/]+)\/(\w+)$/.exec(route);
        if (!act) return { runs: route.endsWith("archived=false") ? state.runs.filter((run) => !run.archived) : state.runs, latest: null };
        const [, id, what] = act;
        state.bodies.push(message.body);
        if (what === "diff") return { run_id: id, branch: null, diff_stat: null, diff: null };
        const change = what === "read" ? { read: message.body?.value !== false } : what === "archive" ? { archived: message.body?.value !== false } : what === "pin" ? { pinned: message.body?.value !== false } : what === "discard" ? { branch: null } : {};
        state.runs = state.runs.map((run) => (run.run_id === id ? { ...run, ...change } : run));
        const run = state.runs.find((each) => each.run_id === id);
        return { run, applied: true, discarded: true, message: "Applied.", snapshot: null, snapshot_ref: null };
      }
      if (message.type === "work/send") {
        const request = message.message as { id?: number; method?: string };
        if (request.id === undefined || !request.method) return undefined;
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id: request.id, result: answers[request.method!] ?? {} } } })));
        return undefined;
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;
  return state;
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

const settle = () => act(async () => { for (let i = 0; i < 25; i += 1) await new Promise((resolve) => setTimeout(resolve, 0)); });
const restart = async () => { act(() => root.unmount()); root = createRoot(box); await start(); };
const start = async () => { await act(async () => root.render(<App />)); await settle(); };
const open = async () => {
  await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "link", payload: { cwd: null, thread: null, page: "night" } } })); });
  await settle();
};
const page = () => box.querySelector('[aria-label="Scheduled"].page')!;
const button = (text: string, within: Element = page()) => [...within.querySelectorAll("button")].find((each) => each.textContent === text)!;
const click = async (text: string, within?: Element) => { await act(async () => button(text, within).click()); await settle(); };
const row = (words: string) => [...page().querySelectorAll("tr.night-run")].filter((each) => each.textContent?.includes(words));
const oldTable = () => [...page().querySelectorAll("h3")].some((title) => title.textContent?.startsWith("Inbox"));
/** What Scheduled's badge in the sidebar counts. */
const badge = () => box.querySelector('[aria-label$=" new"]')?.getAttribute("aria-label") ?? null;
const ON = { scheduled_view: true, night_in_scheduled: true };

describe("with night_in_scheduled off", () => {
  it.each([[{}], [{ night_in_scheduled: true }], [{ scheduled_view: true }]])("keeps Night Shift's own table and marks for %j", async (features) => {
    const state = fakeBridge(features);
    await start();
    expect(badge()).toBe("2 new");
    await open();
    expect(oldTable()).toBe(true);
    // The runs beside it, with scheduled_view alone, read as they did.
    expect(page().textContent!.includes("night-shift: Result of Fix the cart.")).toBe("scheduled_view" in features);
    await click("Fix the cart");
    expect(state.prefs.nightRead).toEqual([FIRST]);
    expect(state.asked.filter((each) => each.startsWith("POST"))).toEqual([]);
    expect(state.prefs.nightMarksMoved).toBeUndefined();
    expect(badge()).toBe("1 new");
  });
});

describe("with night_in_scheduled on", () => {
  it("shows each result once, by its task and project, and counts it once", async () => {
    fakeBridge(ON);
    await start();
    expect(badge()).toBe("2 new");
    await open();
    expect(oldTable()).toBe(false);
    expect(row("Fix the cart")).toHaveLength(1);
    expect(row("Fix the cart")[0]!.textContent).toContain("shop");
    expect(row("Sort the logs")).toHaveLength(1);
  });

  it("opens a result in place, with its transcript, and marks it read", async () => {
    const state = fakeBridge(ON);
    await start();
    await open();
    await click("Fix the cart: Result of Fix the cart.");
    expect(state.runs[0]!.read).toBe(true);
    expect(badge()).toBe("1 new");
    await click("Transcript");
    expect(page().textContent).toContain("said by the agent");
    expect(button("Open as a chat")).toBeDefined();
  });

  it("applies into the task's own project, and pins, discards and archives", async () => {
    const state = fakeBridge(ON);
    await start();
    await open();
    await click("Fix the cart: Result of Fix the cart.");
    await click("Apply");
    expect(state.bodies.at(-1)).toEqual({ cwd: "/work/shop" });
    await click("Pin");
    expect(state.runs[0]!.pinned).toBe(true);
    await click("Unpin");
    await click("Discard");
    expect(state.runs[0]!.branch).toBeNull();
    await click("Archive");
    expect(state.runs[0]!.archived).toBe(true);
    expect(row("Fix the cart")).toHaveLength(0);
    expect(oldTable()).toBe(false);
  });

  it("keeps Mark unread after opening, also after a restart", async () => {
    const state = fakeBridge(ON);
    await start();
    await open();
    await click("Fix the cart: Result of Fix the cart.");
    await click("Mark unread", row("Fix the cart")[0]);
    expect(state.runs[0]!.read).toBe(false);
    expect(badge()).toBe("2 new");
    await restart();
    expect(badge()).toBe("2 new");
    expect(state.runs[0]!.read).toBe(false);
  });

  it("takes the earlier marks over once: Mark unread wins over an old Mark all as read", async () => {
    const state = fakeBridge(ON, { nightSeen: "2026-11-08T00:00:00Z", nightRead: [] });
    state.runs.push(night("20261108-2300-ccc", "Newer", { ended_at_ms: Date.parse("2026-11-09T03:00:00Z") }), sampleRun({ run_id: "run-1", ended_at_ms: ENDED }));
    await start();
    // Read before the switch: the two old results. The newer one and the automation's run stay unread.
    expect(state.runs.map((run) => run.read)).toEqual([true, true, false, false]);
    expect(state.prefs.nightMarksMoved).toBe(true);
    expect(badge()).toBe("2 new");
    await open();
    await click("Mark unread", row("Fix the cart")[0]);
    await restart();
    expect(state.runs[0]!.read).toBe(false);
    expect(badge()).toBe("3 new");
  });

  it("carries a result opened before the switch over by its own mark", async () => {
    const state = fakeBridge(ON, { nightRead: [SECOND] });
    await start();
    expect(state.runs.map((run) => run.read)).toEqual([false, true]);
  });

  it("opens a chat's Night Shift card on that task's run, read", async () => {
    const state = fakeBridge(ON, { nightThreads: { [SECOND]: "019a-chat" } });
    await start();
    const panel = await import("./AutomationsPanel");
    const { resolveAutomationPermissions } = await import("./automations");
    await act(async () => root.render(<div className="page" aria-label="Scheduled"><panel.AutomationsPanel projects={[]} defaultProject={null} night openTask={SECOND}
      permissions={async () => resolveAutomationPermissions({})} onOpenRun={() => {}} notice={() => {}} /></div>));
    await settle();
    expect(state.runs.map((run) => run.read)).toEqual([false, true]);
    expect(row("Sort the logs")[0]!.className).toContain("open");
    expect(row("Fix the cart")[0]!.className).not.toContain("open");
  });

  it("keeps Night Shift's own table while ragon web does not answer", async () => {
    const state = fakeBridge(ON);
    state.down = true;
    await start();
    expect(badge()).toBe("2 new");
    await open();
    expect(oldTable()).toBe(true);
    expect(row("Fix the cart")).toHaveLength(1);
    expect(state.prefs.nightMarksMoved).toBeUndefined();
  });

  it("does not take the run that queued a task for the task's result", async () => {
    const state = fakeBridge(ON);
    state.runs = [queued(FIRST), state.runs[1]!];
    await start();
    expect(badge()).toBe("2 new");
    await open();
    expect(oldTable()).toBe(true);
    expect(row("Fix the cart")).toHaveLength(1);
    await click("All runs (2)");
    expect(button(`weekly-check: Completed with no findings`)).toBeDefined();
  });

  it("shows the result of a task that went on after its run was marked, and does not mark an interrupted one", async () => {
    const state = fakeBridge(ON, { nightSeen: "2026-11-07T00:00:00Z" });
    // Cut off the night before; the first was marked then, so its run is kept as it was.
    const cutOff = { state: "timed_out" as const, ended_at_ms: Date.parse("2026-11-06T06:00:00Z") };
    state.runs = [night(FIRST, "Fix the cart", { ...cutOff, read: true }), night(SECOND, "Sort the logs", cutOff)];
    await start();
    expect(state.runs.map((run) => run.read)).toEqual([true, false]);
    await open();
    expect(oldTable()).toBe(true);
    await click("Fix the cart");
    expect(page().textContent).toContain("Kept result");
  });

  it("keeps a finished task that no run stands for in the old table", async () => {
    const state = fakeBridge(ON);
    state.runs = [state.runs[0]!];
    await start();
    await open();
    expect(row("Fix the cart")).toHaveLength(1);
    expect(row("Sort the logs")).toHaveLength(1);
    expect(oldTable()).toBe(true);
  });
});
