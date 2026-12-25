// @vitest-environment happy-dom
// The sidebar and its rail (tracker #973): the tooltips, the card beside a chat's row, the folding headings, the rows
// drawn while the chats are read, the First steps card, and the groups of the account menu.
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// App reads which host it runs in once, when it is loaded.
vi.hoisted(() => { window.ragonWindowType = "electron"; });

import { App } from "./App";
import { AvatarMenu, FirstSteps, PREVIEW_DELAY, RowPreview, SearchPalette, SpaceRail } from "./SidebarParts";
import { StatusButton, statusLines } from "./StatusButton";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Sent = { type: string; message?: { id: number; method: string } };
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
  vi.useRealTimers();
  vi.unstubAllGlobals();
});
const show = (element: ReactElement) => act(async () => root.render(element));
const noop = () => undefined;

const thread = (id: string, name: string, cwd: string) => ({ id, name, preview: name, cwd, updatedAt: Math.floor(Date.now() / 1000) - 3600, createdAt: 1, ephemeral: false, turns: [], status: { type: "idle" }, source: "vscode" });

/** The desktop app's main process; `list` answers the read of the chats. */
function desktop(list: Promise<unknown>): void {
  const answers: Record<string, unknown> = {
    "thread/list": list, "permissionProfile/list": { data: [] }, "model/list": { data: [] }, "config/read": { config: {} },
    "configRequirements/read": { requirements: null }, "collaborationMode/list": { data: [] }, "fs/readDirectory": { entries: [] },
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: Sent) => {
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: null };
      if (message.type === "night/list") return { tasks: [], reports: [] };
      if (message.type === "night/every-list" || message.type === "mcpb/list") return [];
      const request = message.message;
      if (message.type === "work/send" && request?.method && request.id !== undefined) {
        void Promise.resolve(answers[request.method] ?? {}).then((result) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id: request.id, result } } })));
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;
}

describe("the rail", () => {
  it("names each place in a tooltip of its own, with a house for Home and a line before the pinned places", async () => {
    await show(<SpaceRail spaces={[{ id: "activity", label: "Activity", icon: "activity", open: noop }]} pinned={["activity"]} onPin={noop} onHome={noop} onScheduled={noop} onCustomize={noop} scheduledBadge={0} avatar={null} homeActive />);
    const buttons = [...host.querySelectorAll(".rail-button")];
    expect(buttons.map((button) => button.querySelector('[role="tooltip"]')?.textContent)).toEqual(["Home", "Scheduled", "Customize", "More", "Activity"]);
    expect(buttons.some((button) => button.hasAttribute("title"))).toBe(false);
    expect(buttons[0].querySelector(".icon-house")!.getAttribute("width")).toBe("20");
    expect(host.querySelector(".rail-line")!.nextElementSibling).toBe(buttons[4]);
  });

  it("groups the account menu: who, then Settings and the theme, then Help and Log out", async () => {
    await show(<AvatarMenu initial="R" name="Sam" line={null} label="Account" settingsKey="Ctrl+," shortcutsKey="" onSettings={noop} onShortcuts={noop} onWhatsNew={noop} onGuide={noop} onLogOut={noop} shownTheme="light" onToggleTheme={noop} />);
    await act(async () => host.querySelector<HTMLElement>(".avatar-button")!.click());
    const menu = host.querySelector(".avatar-menu")!;
    expect([...menu.children].map((child) => (child.tagName === "HR" ? "-" : child.textContent))).toEqual(["RSam", "SettingsCtrl+,", "Dark theme", "-", "Help", "Log out"]);
    expect([...menu.querySelectorAll('[role="menuitem"]')].every((item) => item.querySelector(".icon-svg"))).toBe(true);
  });
});

describe("the card beside a chat's row", () => {
  it("opens after the pointer has rested on the row, and goes when it leaves or a button is pressed", async () => {
    vi.useFakeTimers();
    await show(<div className="thread-row"><RowPreview title="Fix the flaky test" age="3h" when="today" place="fetcher" summary="Two tests left." /></div>);
    const row = host.querySelector(".thread-row")!;
    const card = () => document.querySelector(".row-preview");
    const pass = (ms: number) => act(async () => { vi.advanceTimersByTime(ms); });
    const point = (type: string) => act(async () => { row.dispatchEvent(new MouseEvent(type)); });
    await point("mouseenter");
    await pass(PREVIEW_DELAY - 1);
    expect(card()).toBeNull();
    await pass(1);
    expect(card()!.textContent).toBe("Fix the flaky test3hfetcherTwo tests left.");
    await point("mousedown");
    expect(card()).toBeNull();
    await point("mouseenter");
    await point("mouseleave");
    await pass(PREVIEW_DELAY);
    expect(card()).toBeNull();
  });
});

describe("the card in a right-to-left language", () => {
  it("opens to the left of the row, inside the window", async () => {
    vi.useFakeTimers();
    await show(<div dir="rtl"><div className="thread-row"><RowPreview title="Fix the flaky test" age="3h" when="today" place="fetcher" /></div></div>);
    const row = host.querySelector<HTMLElement>(".thread-row")!;
    row.getBoundingClientRect = () => ({ left: 700, right: 1000, top: 40 }) as DOMRect;
    await act(async () => { row.dispatchEvent(new MouseEvent("mouseenter")); vi.advanceTimersByTime(PREVIEW_DELAY); });
    const card = document.querySelector<HTMLElement>(".row-preview")!;
    expect(card.style.left).toBe("");
    expect(card.style.right).toBe(`${window.innerWidth - 700 + 8}px`);
    expect(card.getAttribute("dir")).toBe("rtl");
  });
});

describe("the sidebar's lists", () => {
  it("draws rows while the chats are read, then the chats, and folds Projects", async () => {
    let answer: (list: unknown) => void = noop;
    desktop(new Promise((resolve) => { answer = resolve; }));
    await show(<App />);
    await vi.waitFor(() => expect(host.querySelector(".skeleton-rows")).not.toBeNull());
    await act(async () => answer({ data: [thread("t1", "Tidy the parser", "/scratch/fetcher")], nextCursor: null }));
    await vi.waitFor(() => expect(host.querySelector(".skeleton-rows")).toBeNull());
    const projects = () => [...host.querySelectorAll<HTMLElement>(".section-toggle")].find((entry) => entry.textContent === "Projects")!;
    expect(projects().getAttribute("aria-expanded")).toBe("true");
    expect(host.querySelector(".no-projects")).not.toBeNull();
    await act(async () => projects().click());
    expect(projects().getAttribute("aria-expanded")).toBe("false");
    expect(host.querySelector(".no-projects")).toBeNull();
    const steps = host.querySelector(".first-steps")!;
    expect(steps.querySelector("header span")!.textContent).toBe("1 of 3");
    await act(async () => steps.querySelector<HTMLElement>("header button")!.click());
    expect(host.querySelector(".first-steps")).toBeNull();
    expect(host.querySelector(".nav-line .quick-ask")).not.toBeNull();
  });

  it("has no First steps once each was done", async () => {
    await show(<FirstSteps steps={[{ id: "a", label: "Ask something", done: true, run: noop }]} onClose={noop} />);
    expect(host.innerHTML).toBe("");
  });
});

it("names a chat's place in the search window, before its key", async () => {
  await show(<SearchPalette chats={[{ id: "t1", title: "Tidy the parser", key: "Ctrl+1", project: "fetcher" }]} actions={[]} onOpenChat={noop} onSettings={noop} onClose={noop} />);
  expect(host.querySelector(".palette-option")!.textContent).toBe("Tidy the parserfetcherCtrl+1");
});

it("draws how full the context is as a bar in the status menu", async () => {
  await show(<StatusButton lines={statusLines({ working: 0, monitor: null, airgap: null, usage: { used: 450, window: 1000, percent: 45 }, onCompress: null })} />);
  await act(async () => host.querySelector<HTMLElement>(".status-button")!.click());
  expect(host.querySelector<HTMLElement>(".status-line .meter > span")!.style.width).toBe("45%");
});
