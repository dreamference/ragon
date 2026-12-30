// @vitest-environment happy-dom
// Dates and times follow the chosen language, not the machine's (tracker #1942): the sidebar's chat
// rows, a turn's time, the Activity timeline and a pull request's comments.
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ActivityView } from "./ActivityView";
import { App, Turn } from "./App";
import * as bridge from "./bridge";
import { LANGUAGE_KEY } from "./i18n";
import { DesktopLanguage, desktopLabel } from "./i18n/desktop";
import { PullRequestsTab } from "./PullRequestsTab";

// The page reads its host once, as it is imported.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

/** A date long past, so a chat row shows the date and not "3d". */
const AT = 86_400 * 40;
const LOCALE = "pt";
const DAY = new Date(AT * 1000);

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
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const show = (node: ReactNode) => act(async () => root.render(<DesktopLanguage.Provider value={LOCALE}>{node}</DesktopLanguage.Provider>));

describe("dates in the chosen language", () => {
  it("a turn's time and its tooltip", async () => {
    const turn = { id: "t", status: "completed", error: null, at: AT, items: [{ type: "agentMessage", id: "a", text: "Done." }] };
    await show(<Turn turn={turn as unknown as Parameters<typeof Turn>[0]["turn"]} last={false} commandOutput="running" onRevert={() => {}} onEdit={null} onFork={null} />);
    const time = host.querySelector("time.turn-time")!;
    expect(time.getAttribute("title")).toBe(DAY.toLocaleString(LOCALE));
    expect(time.textContent).toBe(DAY.toLocaleTimeString(LOCALE, { hour: "numeric", minute: "2-digit" }));
  });

  it("the Activity timeline's day headings and times", async () => {
    const thread = { id: "one", name: "Fix it", preview: "", cwd: "/w", updatedAt: AT, ephemeral: false };
    const client = { request: async () => ({ data: [{ id: "t", startedAt: AT, items: [{ type: "webSearch", id: "w", query: "x" }] }] }) };
    await show(<ActivityView client={client as never} threads={[thread as never]} projects={[]} needs={{ entries: [] } as never} onOpen={() => {}} onClose={() => {}} />);
    const tab = [...host.querySelectorAll("button")].find((button) => button.textContent === desktopLabel("activityTimeline", LOCALE))!;
    await act(async () => tab.click());
    await vi.waitFor(() => expect(host.querySelector(".activity-time")).not.toBeNull());
    expect(host.querySelector(".activity-day")?.textContent).toBe(DAY.toLocaleDateString(LOCALE, { weekday: "short", day: "numeric", month: "short" }));
    expect(host.querySelector(".activity-time")?.textContent).toBe(DAY.toLocaleTimeString(LOCALE, { hour: "2-digit", minute: "2-digit" }));
  });

  it("a pull request's comments", async () => {
    const pr = { number: 7, title: "Tidy", url: "u", headRefName: "a", baseRefName: "main", author: { login: "x" } };
    vi.spyOn(bridge.prs, "list").mockResolvedValue([pr as never]);
    vi.spyOn(bridge.prs, "view").mockResolvedValue(pr as never);
    vi.spyOn(bridge.prs, "diff").mockResolvedValue("");
    vi.spyOn(bridge.prs, "activity").mockResolvedValue({ comments: [{ author: { login: "y" }, body: "ok", createdAt: DAY.toISOString() }], reviews: [] } as never);
    await show(<PullRequestsTab root="/w" thread={null} onCompose={() => {}} notice={() => {}} />);
    await vi.waitFor(() => expect(host.querySelector(".pr-row")).not.toBeNull());
    await act(async () => host.querySelector<HTMLButtonElement>(".pr-row")!.click());
    await vi.waitFor(() => expect(host.querySelector(".pr-activity .pr-meta")?.textContent).toContain(DAY.toLocaleString(LOCALE)));
  });

  it("a chat row in the sidebar and its card", async () => {
    localStorage.setItem(LANGUAGE_KEY, LOCALE);
    const thread = { id: "one", name: "Fix it", preview: "", cwd: "/scratch/ask/q-1a", createdAt: AT, updatedAt: AT, turns: [], status: { type: "idle" }, modelProvider: "ragon", source: "vscode" };
    const answers: Record<string, unknown> = {
      "thread/list": { data: [thread], nextCursor: null }, "permissionProfile/list": { data: [] }, "model/list": { data: [] },
      "config/read": { config: { features: { desktop_languages: true } } }, "configRequirements/read": { requirements: null },
      "collaborationMode/list": { data: [] }, "fs/readDirectory": { entries: [] },
    };
    window.electronBridge = {
      sendMessageFromView: async (message: { type: string; message?: { id?: number; method?: string } }) => {
        if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        if (message.type === "work/target") return { cwd: null };
        const request = message.message;
        if (message.type !== "work/send" || request?.id === undefined || !request.method) return null;
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id: request.id, result: answers[request.method!] ?? {} } } })));
        return undefined;
      },
    } as unknown as typeof window.electronBridge;
    await act(async () => root.render(<App />));
    const card = DAY.toLocaleString(LOCALE);
    const date = DAY.toLocaleDateString(LOCALE, { month: "short", day: "numeric" });
    const chat = await vi.waitFor(() => {
      const found = host.querySelector("button.thread");
      expect(found).not.toBeNull();
      return found!;
    });
    // The card opens after the pointer has rested on the row.
    await act(async () => { chat.parentElement!.dispatchEvent(new MouseEvent("mouseenter")); });
    await vi.waitFor(() => {
      const age = document.querySelector(".row-preview-title span");
      expect(age?.getAttribute("title")).toBe(card);
      expect(age?.textContent).toBe(date);
    }, { timeout: 5000 });
  }, 20_000);
});
