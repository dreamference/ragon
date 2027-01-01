// @vitest-environment happy-dom
// The sidebar and its rail (tracker #973): the tooltips, the card beside a chat's row, the folding headings, the rows
// drawn while the chats are read, the First steps card, the groups of the account menu, the tip buttons of the
// sidebar's header and its foot (test gaps #3541, #3545); Recents and Projects folding and staying folded
// (tracker #3418), and the sections of the activity view (tracker #3421).
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// App reads which host it runs in once, when it is loaded.
vi.hoisted(() => { window.ragonWindowType = "electron"; });

import { App } from "./App";
import type { Turn } from "./protocol/v2/Turn";
import { AvatarMenu, FirstSteps, PREVIEW_DELAY, RowPreview, SearchPalette, SidebarFoot, SpaceRail, TipButton, type Space } from "./SidebarParts";
import { StatusButton, statusLines } from "./StatusButton";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Sent = { type: string; message?: { id: number; method: string }; values?: Record<string, unknown> };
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
  window.location.hash = "";
  vi.useRealTimers();
  vi.unstubAllGlobals();
});
const show = (element: ReactElement) => act(async () => root.render(element));
const noop = () => undefined;

const thread = (id: string, name: string, cwd: string, turns: Turn[] = []) => ({ id, name, preview: name, cwd, updatedAt: Math.floor(Date.now() / 1000) - 3600, createdAt: 1, ephemeral: false, turns, status: { type: "idle" }, source: "vscode" });

/** The desktop app's main process; `list` answers the read of the chats. `stored` is what it keeps of the window's preferences (prefs.ts): a start reads it, a write adds to it. `front` is the chat the window starts with. */
function desktop(list: Promise<unknown>, stored: Record<string, unknown> | null = null, front: ReturnType<typeof thread> | null = null): void {
  const answers: Record<string, unknown> = {
    "thread/list": list, "permissionProfile/list": { data: [] }, "model/list": { data: [] }, "config/read": { config: {} },
    "configRequirements/read": { requirements: null }, "collaborationMode/list": { data: [] }, "fs/readDirectory": { entries: [] },
    ...(front ? { "thread/resume": { thread: front } } : {}),
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: Sent) => {
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: null, thread: front?.id ?? null };
      if (message.type === "prefs/read") return stored ? { ...stored } : null;
      if (message.type === "prefs/write") return stored && Object.assign(stored, message.values);
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type === "night/list") return { tasks: [], reports: [] };
      if (message.type === "night/every-list" || message.type === "mcpb/list" || message.type === "git/repos" || message.type === "editors/list") return [];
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

  it("pins a place to the rail from the More menu with its own pin, and unpins it from there (tracker #3538)", async () => {
    const onPin = vi.fn();
    const openSpace = vi.fn();
    const spaces: Space[] = [{ id: "activity", label: "Activity", icon: "activity", open: openSpace }];
    const rail = (pinned: string[]) => <SpaceRail spaces={spaces} pinned={pinned} onPin={onPin} onHome={noop} onScheduled={noop} onCustomize={noop} scheduledBadge={0} avatar={null} homeActive />;
    const pin = () => host.querySelector<HTMLButtonElement>(".rail-menu .pin-space")!;
    const pinShows = () => [pin().getAttribute("aria-label"), pin().getAttribute("aria-pressed"), pin().getAttribute("title"), pin().querySelector("svg")!.getAttribute("class")];
    await show(rail([]));
    // The line and the code-review entry are there before anything is pinned (#2217 V009).
    expect(host.querySelector(".rail-line")).not.toBeNull();
    await act(async () => host.querySelector<HTMLElement>(".rail-more > button")!.click());
    expect(pinShows()).toEqual(["Pin", "false", "Pin Activity to the rail", "icon-svg icon-pin"]);
    // Each row ends in a chevron, or a check once it is on the rail (#2217 L010).
    expect(host.querySelector(".rail-menu .menu-row .row-end svg")!.getAttribute("class")).toBe("icon-svg icon-chevronRight");
    await act(async () => pin().click());
    expect(onPin.mock.calls).toEqual([["activity"]]);
    // The pin only pins: it does not open the place, and the menu stays for the next one.
    expect(openSpace).not.toHaveBeenCalled();
    expect(host.querySelector(".rail-menu")).not.toBeNull();
    await show(rail(["activity"]));
    expect(pinShows()).toEqual(["Unpin", "true", "Unpin Activity from the rail", "icon-svg icon-pin"]);
    expect(host.querySelector(".rail-menu .menu-row .row-end svg")!.getAttribute("class")).toBe("icon-svg icon-check");
    expect(host.querySelector(".rail-line")).not.toBeNull();
    expect(host.querySelector('.rail-button[aria-label="Activity"]')).not.toBeNull();
    await act(async () => pin().click());
    expect(onPin.mock.calls).toEqual([["activity"], ["activity"]]);
  });

  it("#6095 moves keyboard focus through Account and returns it on Escape", async () => {
    await show(<AvatarMenu initial="R" name="Account" line={null} label="Account" settingsKey="" shortcutsKey="" onSettings={noop} onShortcuts={noop} onWhatsNew={noop} onGuide={noop} onLogOut={noop} />);
    const account = host.querySelector<HTMLButtonElement>(".avatar-button")!;
    const press = (key: string) => act(async () => {
      document.activeElement?.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    });
    account.focus();
    await act(async () => account.click());
    expect(document.activeElement?.textContent).toBe("Settings");
    await press("ArrowDown");
    expect(document.activeElement?.textContent).toBe("Help");
    await press("ArrowRight");
    expect(document.activeElement?.textContent).toBe("What's new");
    await press("End");
    expect(document.activeElement?.textContent).toBe("User guide");
    await press("Escape");
    expect(document.activeElement?.textContent).toBe("Help");
    await press("Escape");
    expect(host.querySelector(".avatar-menu")).toBeNull();
    expect(document.activeElement).toBe(account);
  });

  it("has the code-review entry on the rail after the line, before anything is pinned (#2217 V009)", async () => {
    const onReview = vi.fn();
    await show(<SpaceRail spaces={[]} pinned={[]} onPin={noop} onHome={noop} onScheduled={noop} onCustomize={noop} onReview={onReview} scheduledBadge={0} avatar={null} homeActive />);
    const entry = host.querySelector<HTMLButtonElement>('.rail-button[aria-label="Code review"]')!;
    expect(host.querySelector(".rail-line")!.nextElementSibling).toBe(entry);
    await act(async () => entry.click());
    expect(onReview).toHaveBeenCalledTimes(1);
  });

  it("separates the groups of the More menu with a line (#2217 L010)", async () => {
    const spaces: Space[] = [
      { id: "activity", label: "Activity", icon: "activity", open: noop },
      { id: "forge", label: "Code", icon: "code", open: noop, group: "code" },
    ];
    await show(<SpaceRail spaces={spaces} pinned={[]} onPin={noop} onHome={noop} onScheduled={noop} onCustomize={noop} scheduledBadge={0} avatar={null} homeActive />);
    await act(async () => host.querySelector<HTMLElement>(".rail-more > button")!.click());
    expect([...host.querySelector(".rail-menu")!.children].map((child) => (child.tagName === "HR" ? "-" : child.className.includes("menu-row") ? "row" : "label"))).toEqual(["label", "row", "-", "row"]);
  });

  it("shows a grey value on three rows of the account menu (#2217 V102)", async () => {
    await show(<AvatarMenu initial="R" name="Example account" line="Signed in with a key" label="Account" settingsKey="Ctrl+," shortcutsKey="Ctrl+/" onSettings={noop} onShortcuts={noop} onWhatsNew={noop} onGuide={noop} onLogOut={noop} shownTheme="light" onToggleTheme={noop} />);
    await act(async () => host.querySelector<HTMLElement>(".avatar-button")!.click());
    const values = [...host.querySelectorAll(".avatar-menu .menu-key")].map((key) => [key.closest("button")!.firstElementChild!.nextSibling!.textContent, key.textContent]);
    expect(values).toEqual([["Settings", "Ctrl+,"], ["Help", "Ctrl+/"], ["Log out", "Signed in with a key"]]);
  });

  it("groups the account menu: who, then Settings and the theme, then Help and Log out", async () => {
    await show(<AvatarMenu initial="R" name="Sam" line={null} label="Account" settingsKey="Ctrl+," shortcutsKey="" onSettings={noop} onShortcuts={noop} onWhatsNew={noop} onGuide={noop} onLogOut={noop} shownTheme="light" onToggleTheme={noop} />);
    await act(async () => host.querySelector<HTMLElement>(".avatar-button")!.click());
    const menu = host.querySelector(".avatar-menu")!;
    expect([...menu.children].map((child) => (child.tagName === "HR" ? "-" : child.textContent))).toEqual(["RSam", "SettingsCtrl+,", "Dark theme", "-", "Help", "Log out"]);
    expect([...menu.querySelectorAll('[role="menuitem"]')].every((item) => item.querySelector(".icon-svg"))).toBe(true);
  });
});

describe("the Code review button of the rail, and the actions that share its pane (#2217 V009)", () => {
  const CHAT = thread("t1", "Tidy the parser", "/scratch/fetcher");
  const railButton = () => host.querySelector<HTMLButtonElement>('.rail-button[aria-label="Code review"]')!;
  const headerButton = () => host.querySelector<HTMLButtonElement>('button.bar-action[aria-label="Review"]')!;
  const pane = () => host.querySelector(".review-pane");
  const active = () => railButton().classList.contains("active");
  const click = (button: HTMLElement) => act(async () => button.click());
  const press = (keys: KeyboardEventInit) => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { ...keys, bubbles: true, cancelable: true })); });

  /** The window in Work with a chat in front and `stored` applied; the review tab has never been opened. */
  async function work(stored: Record<string, unknown>, front: typeof CHAT | null = CHAT) {
    window.location.hash = "#work";
    desktop(Promise.resolve({ data: [CHAT], nextCursor: null }), stored, front);
    await show(<App />);
    await vi.waitFor(() => {
      expect(railButton()).not.toBeNull();
      expect(host.querySelector(".composer textarea")).not.toBeNull();
      if (front) expect(host.querySelector(".worktree-header, .desk-view-switch")).not.toBeNull();
    });
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 50)); });
    expect(pane()).toBeNull();
    expect(active()).toBe(false);
  }

  it("shows the pane on the first click when the kept layout is the chat alone, and closes it on the next", async () => {
    const stored: Record<string, unknown> = { layout: "chat" };
    await work(stored);
    await click(railButton());
    expect(pane()).not.toBeNull();
    expect(active()).toBe(true);
    expect(stored.layout).toBe("split");
    await click(railButton());
    expect(pane()).toBeNull();
    expect(active()).toBe(false);
  });

  it("goes from Ask to Work with the pane, and is active only while the pane is on screen", async () => {
    await work({});
    await click(railButton());
    expect(pane()).not.toBeNull();
    await click(host.querySelector<HTMLElement>('.mode-button')!);
    await click(host.querySelector<HTMLElement>('.mode-switch [role="menuitemradio"]')!);
    expect(pane()).toBeNull();
    expect(active()).toBe(false);
    await click(railButton());
    expect(window.location.hash).toBe("#work");
    expect(pane()).not.toBeNull();
    expect(active()).toBe(true);
  });

  it("opens the pane over a folder's file view whose details are closed", async () => {
    await work({ folderViews: { [CHAT.cwd]: "files" } });
    await click(railButton());
    expect(pane()).not.toBeNull();
    expect(active()).toBe(true);
    await click([...host.querySelectorAll<HTMLElement>("button")].find((button) => button.textContent === "Hide details")!);
    expect(pane()).toBeNull();
    expect(active()).toBe(false);
    await click(railButton());
    expect(pane()).not.toBeNull();
  });

  const editedChat = thread(CHAT.id, CHAT.name, CHAT.cwd, [{
    id: "edit-turn",
    status: "completed",
    itemsView: "full",
    startedAt: null,
    completedAt: null,
    durationMs: null,
    error: null,
    items: [{
      type: "fileChange",
      id: "edit-item",
      status: "completed",
      changes: [{ path: "parser.ts", kind: { type: "update", move_path: null }, diff: "@@ -1 +1 @@\n-old\n+new\n" }],
    }],
  }]);
  const reviewTab = () => host.querySelector<HTMLElement>('[role="tab"][title="Review"]');
  const reviewBody = () => host.querySelector<HTMLElement>('[role="tabpanel"][aria-label="Review"]');
  const viewChanges = () => host.querySelector<HTMLButtonElement>('button[title="Open the review pane"]')!;
  const openEditedFile = () => click(host.querySelector<HTMLButtonElement>('button[aria-label="Open parser.ts in a tab"]')!);

  it("brings a background Review tab to the front and closes it only when selected", async () => {
    await work({}, editedChat);
    await click(railButton());
    await openEditedFile();
    expect(reviewBody()?.hidden).toBe(true);
    expect.soft(active()).toBe(false);
    expect.soft(headerButton().getAttribute("aria-pressed")).toBe("false");

    await click(railButton());
    expect(reviewBody()?.hidden).toBe(false);
    expect(active()).toBe(true);
    expect(headerButton().getAttribute("aria-pressed")).toBe("true");
    await click(railButton());
    expect(reviewTab()).toBeNull();
    expect(host.querySelector('[role="tab"][aria-selected="true"]')?.textContent?.trim()).toBe("parser.ts");
  });

  it.each([
    ["Scheduled", ".scheduled-page", false],
    ["Scheduled", ".scheduled-page", true],
    ["Customize", ".extensions-page", false],
    ["Customize", ".extensions-page", true],
  ] as const)("shows Review from %s (%s, existing Review: %s)", async (label, page, previouslyOpen) => {
    await work({}, editedChat);
    if (previouslyOpen) await click(railButton());
    await click(host.querySelector<HTMLButtonElement>(`.rail-button[aria-label="${label}"]`)!);
    expect(host.querySelector(page)).not.toBeNull();
    expect.soft(active()).toBe(false);

    await click(railButton());
    expect(host.querySelector(page)).toBeNull();
    expect(reviewBody()?.hidden).toBe(false);
    expect(active()).toBe(true);
  });

  it("View changes reveals Review from the chat-only layout and keeps it open on repeat", async () => {
    const stored = { layout: "chat" };
    await work(stored, editedChat);
    await click(viewChanges());
    expect(reviewBody()?.hidden).toBe(false);
    expect(stored.layout).toBe("split");
    await click(viewChanges());
    expect(reviewBody()?.hidden).toBe(false);
  });

  it("reopens the last closed Review tab from the chat-only layout", async () => {
    const stored = { layout: "split" };
    await work(stored, editedChat);
    await openEditedFile();
    await click(railButton());
    await click(host.querySelector<HTMLButtonElement>('button[aria-label="Close the Review tab"]')!);
    expect(reviewTab()).toBeNull();
    await click([...host.querySelectorAll<HTMLButtonElement>('.layout-switch button')].find((button) => button.textContent === "Hide")!);
    expect(stored.layout).toBe("chat");
    expect(pane()).toBeNull();

    await press({ key: "T", ctrlKey: true, shiftKey: true });
    expect(reviewBody()?.hidden).toBe(false);
    expect(stored.layout).toBe("split");
  });

  const ways: [string, () => Promise<void>][] = [
    ["the command", async () => {
      await press({ key: "k", ctrlKey: true });
      const query = host.querySelector<HTMLInputElement>(".command-menu input")!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(query, "Open the review");
        query.dispatchEvent(new Event("input", { bubbles: true }));
      });
      expect(host.querySelector(".command-menu .selected .command-label")?.textContent).toBe("Open the review");
      await act(async () => { query.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); });
    }],
    ["the keys", () => press({ key: "G", ctrlKey: true, shiftKey: true })],
    ["the header's button", () => click(headerButton())],
  ];
  it.each(ways)("%s shows the pane at the first use when the kept layout is the chat alone", async (_name, use) => {
    await work({ layout: "chat" });
    expect(headerButton().getAttribute("aria-pressed")).toBe("false");
    await use();
    expect(pane()).not.toBeNull();
    expect(headerButton().getAttribute("aria-pressed")).toBe("true");
    await use();
    expect(pane()).toBeNull();
    expect(headerButton().getAttribute("aria-pressed")).toBe("false");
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
    expect(steps.querySelector("header span")!.textContent).toBe("2 of 4");
    await act(async () => steps.querySelector<HTMLElement>("header button")!.click());
    await act(async () => [...steps.querySelectorAll<HTMLElement>('[role="menuitem"]')].find((item) => item.textContent === "Dismiss checklist")!.click());
    expect(host.querySelector(".first-steps")).toBeNull();
    expect(host.querySelector(".nav-line .quick-ask")).not.toBeNull();
  });

  it("folds Recents and Projects when their headings are clicked, and both stay folded after a reload", async () => {
    window.location.hash = "#work";
    const chats = { data: [thread("w1", "Tidy the parser", "/scratch/fetcher"), thread("w2", "Fix the clock", "/scratch/keeper")], nextCursor: null };
    /** What the main process keeps of the window's preferences: Recents open at first; Projects is open by default. */
    const stored: Record<string, unknown> = { recentsOpen: true };
    let read: (list: unknown) => void = noop;
    /** Opens the window in Work, the chats still being read. */
    const open = async () => {
      desktop(new Promise((resolve) => { read = resolve; }), stored);
      await show(<App />);
      await vi.waitFor(() => expect(host.querySelector(".recents .section-toggle")).not.toBeNull());
      await vi.waitFor(() => expect(host.querySelector(".skeleton-rows")).not.toBeNull());
    };
    /** The main process answers the read of the chats; the rows are drawn once they are in. */
    const loaded = async () => {
      await act(async () => read(chats));
      await vi.waitFor(() => expect(host.querySelector(".skeleton-rows")).toBeNull());
    };
    const heading = (name: string) => [...host.querySelectorAll<HTMLElement>(".section-toggle")].find((entry) => entry.textContent === name)!;
    const rows = (scope: string) => [...host.querySelectorAll(`${scope} .thread-row .thread-label`)].map((row) => row.textContent).sort();
    const projects = () => rows("section.project:not(.recents)");
    const recents = () => rows(".recents");
    const both = ["Fix the clock", "Tidy the parser"];

    await open();
    await loaded();
    await vi.waitFor(() => expect(recents()).toEqual(both));
    expect(projects()).toEqual(both);
    expect(heading("Projects").getAttribute("aria-expanded")).toBe("true");
    expect(heading("Recents").getAttribute("aria-expanded")).toBe("true");

    // Each heading folds what is under it, and only that.
    await act(async () => heading("Projects").click());
    expect(heading("Projects").getAttribute("aria-expanded")).toBe("false");
    expect(projects()).toEqual([]);
    expect(host.querySelector(".no-projects")).toBeNull();
    expect(recents()).toEqual(both);
    await act(async () => heading("Recents").click());
    expect(heading("Recents").getAttribute("aria-expanded")).toBe("false");
    expect(recents()).toEqual([]);

    // A reload reads what the window wrote: both stay folded with the chats known, until a heading is clicked.
    act(() => root.unmount());
    root = createRoot(host);
    await open();
    await loaded();
    expect(heading("Projects").getAttribute("aria-expanded")).toBe("false");
    expect(heading("Recents").getAttribute("aria-expanded")).toBe("false");
    expect(host.querySelector(".thread-row")).toBeNull();
    await act(async () => heading("Projects").click());
    expect(projects()).toEqual(both);
    expect(recents()).toEqual([]);
    await act(async () => heading("Recents").click());
    expect(recents()).toEqual(both);
  });

  it("first_steps_covers_node_step_collapse_actions_menu_and_progress_marker", async () => {
    const stored: Record<string, unknown> = {};
    const open = async (chats: unknown[]) => {
      desktop(Promise.resolve({ data: chats, nextCursor: null }), stored);
      await show(<App />);
      await vi.waitFor(() => expect(host.querySelector(".bell-button")).not.toBeNull());
      await vi.waitFor(() => expect(host.querySelector(".skeleton-rows")).toBeNull());
    };
    const reopen = async (chats: unknown[]) => {
      act(() => root.unmount());
      root = createRoot(host);
      await open(chats);
    };
    const card = () => host.querySelector<HTMLElement>(".first-steps");
    const steps = () => [...card()!.querySelectorAll<HTMLButtonElement>(".first-step")].map((step) => [step.textContent, step.disabled]);
    const choose = async (name: string) => {
      await act(async () => card()!.querySelector<HTMLButtonElement>('button[aria-haspopup="menu"]')!.click());
      const items = [...card()!.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
      expect(items.map((item) => item.textContent)).toContain(name);
      await act(async () => items.find((item) => item.textContent === name)!.click());
    };

    // The node answered and one Work task ran: two of the four are ticked without a click.
    await open([thread("w1", "Tidy the parser", "/scratch/fetcher")]);
    expect(steps()).toEqual([["Connect to a node", true], ["Open a project folder", false], ["Ask a question", false], ["Run a Work task", true]]);
    expect(card()!.querySelector("header span")!.textContent).toBe("2 of 4");
    expect(card()!.querySelector<HTMLElement>(".meter > span")!.style.width).toBe("50%");

    // Collapsed it keeps its title and its progress, also after a restart.
    await choose("Collapse");
    expect(steps()).toEqual([]);
    expect(stored.firstStepsCollapsed).toBe(true);
    await reopen([thread("w1", "Tidy the parser", "/scratch/fetcher")]);
    expect(steps()).toEqual([]);
    expect(card()!.querySelector("header strong")!.textContent).toBe("First steps");
    expect(card()!.querySelector("header span")!.textContent).toBe("2 of 4");
    await act(async () => card()!.querySelector<HTMLButtonElement>('button[aria-label="Expand"]')!.click());
    expect(steps()).toHaveLength(4);
    expect(stored.firstStepsCollapsed).toBe(false);

    // Five chats do not hide it while a step is open; dismissing does, for good.
    const five = ["w1", "w2", "w3", "w4", "w5"].map((id) => thread(id, id, "/scratch/fetcher"));
    await reopen(five);
    expect(steps()).toHaveLength(4);
    await choose("Dismiss checklist");
    expect(card()).toBeNull();
    expect(stored.firstStepsHidden).toBe(true);
    await reopen(five);
    expect(card()).toBeNull();
  });

  it("says once that every First step is done, and keeps the card away from then on", async () => {
    const close = vi.fn();
    const steps = (done: boolean) => [{ id: "a", label: "Ask something", done, run: noop }];
    await show(<FirstSteps steps={steps(false)} onClose={close} />);
    expect(close).not.toHaveBeenCalled();
    await show(<FirstSteps steps={steps(true)} onClose={close} />);
    expect(close).toHaveBeenCalledTimes(1);
    await show(<FirstSteps steps={steps(true)} onClose={close} hidden />);
    expect(host.querySelector(".first-steps strong")!.textContent).toBe("All steps done");
    await act(async () => host.querySelector<HTMLElement>('button[aria-label="Close First steps"]')!.click());
    expect(host.innerHTML).toBe("");
    expect(close).toHaveBeenCalledTimes(1);
  });

  it("has no First steps once each was done", async () => {
    await show(<FirstSteps steps={[{ id: "a", label: "Ask something", done: true, run: noop }]} onClose={noop} />);
    expect(host.innerHTML).toBe("");
  });
});

describe("the activity view in the sidebar", () => {
  it("folds a section from its options, and it stays folded after a reload", async () => {
    const chats = { data: [thread("w1", "Tidy the parser", "/scratch/fetcher"), thread("w2", "Fix the clock", "/scratch/keeper")], nextCursor: null };
    /** The window's preferences as the main process keeps them: one chat unread, the other pinned. */
    const stored: Record<string, unknown> = { unreadThreads: ["w1"], pinnedThreads: ["w2"] };
    let read: (list: unknown) => void = noop;
    /** Opens the window, the chats still being read, then has them read. */
    const open = async () => {
      desktop(new Promise((resolve) => { read = resolve; }), stored);
      await show(<App />);
      await vi.waitFor(() => expect(host.querySelector(".bell-button")).not.toBeNull());
      await vi.waitFor(() => expect(host.querySelector(".skeleton-rows")).not.toBeNull());
      await act(async () => read(chats));
      await vi.waitFor(() => expect(host.querySelector(".skeleton-rows")).toBeNull());
    };
    const side = () => host.querySelector<HTMLElement>(".activity-side");
    const list = (name: string) => side()?.querySelector(`[aria-label="${name}"]`);
    const names = (name: string) => [...(list(name)?.querySelectorAll(".activity-summary") ?? [])].map((row) => row.textContent);
    /** The view's options, opened if clicking one closed them. */
    const options = async () => {
      const menu = () => side()?.querySelector<HTMLElement>('[aria-label="Activity options"]');
      if (!menu()) await act(async () => side()!.querySelector<HTMLButtonElement>('button[aria-label="More"]')!.click());
      return menu()!;
    };
    const section = (menu: HTMLElement, name: string) => [...menu.querySelectorAll<HTMLElement>('[role="menuitemcheckbox"]')].find((item) => item.textContent === name)!;
    const checked = async () => [...(await options()).querySelectorAll('[role="menuitemcheckbox"]')].map((item) => item.getAttribute("aria-checked"));

    await open();
    await act(async () => host.querySelector<HTMLButtonElement>(".bell-button")!.click());
    await vi.waitFor(() => expect(side()).not.toBeNull());
    // The bell shows what needs the user and the pinned chats, each in its section.
    await vi.waitFor(() => expect(names("What needs you")).toEqual(["Tidy the parser"]));
    expect(names("Pinned chats")).toEqual(["Fix the clock"]);
    expect(await checked()).toEqual(["true", "true", "true"]);

    // Each option folds its section, and only that.
    await act(async () => section(await options(), "Priority section").click());
    expect(list("What needs you")).toBeNull();
    expect(names("Pinned chats")).toEqual(["Fix the clock"]);
    await act(async () => section(await options(), "Pinned").click());
    expect(list("Pinned chats")).toBeNull();
    expect(await checked()).toEqual(["false", "false", "true"]);

    // A reload reads what the window wrote: both sections stay folded, though their chats are known, until an option is clicked.
    act(() => root.unmount());
    root = createRoot(host);
    await open();
    await act(async () => host.querySelector<HTMLButtonElement>(".bell-button")!.click());
    await vi.waitFor(() => expect(list("What needs you")).toBeNull());
    expect(list("Pinned chats")).toBeNull();
    expect(side()!.textContent).toContain("Needs you");
    expect(await checked()).toEqual(["false", "false", "true"]);
    await act(async () => section(await options(), "Priority section").click());
    expect(names("What needs you")).toEqual(["Tidy the parser"]);
    expect(list("Pinned chats")).toBeNull();
  });
});

it("names a chat's place in the search window, before its key", async () => {
  await show(<SearchPalette chats={[{ id: "t1", title: "Tidy the parser", key: "Ctrl+1", project: "fetcher" }]} found={[]} onQuery={noop} actions={[]} onOpenChat={noop} onSettings={noop} onClose={noop} />);
  expect(host.querySelector(".palette-option")!.textContent).toBe("Tidy the parserfetcherCtrl+1");
});

it("draws how full the context is as a bar in the status menu", async () => {
  await show(<StatusButton lines={statusLines({ working: 0, monitor: null, airgap: null, usage: { used: 450, window: 1000, percent: 45 }, onCompress: null })} />);
  await act(async () => host.querySelector<HTMLElement>(".status-button")!.click());
  expect(host.querySelector<HTMLElement>(".status-line .meter > span")!.style.width).toBe("45%");
});

describe("the tip buttons of the sidebar's header", () => {
  it("runs its action when pressed, and names the action and its key in a tooltip (test gap #3541)", async () => {
    const run = vi.fn();
    await show(<TipButton label="View activity" keys="Ctrl+Alt+U" icon="bell" onClick={run} />);
    const button = host.querySelector<HTMLButtonElement>("button.icon.tip-button")!;
    expect(button.getAttribute("aria-label")).toBe("View activity");
    expect(button.hasAttribute("aria-pressed")).toBe(false);
    expect(button.querySelector('[role="tooltip"].tip')!.textContent).toBe("View activityCtrl+Alt+U");
    expect(button.querySelector(".tip kbd")!.textContent).toBe("Ctrl+Alt+U");
    expect(button.querySelector(".icon-bell")!.getAttribute("width")).toBe("16");
    expect(button.hasAttribute("title")).toBe(false);
    expect(run).not.toHaveBeenCalled();
    await act(async () => button.click());
    expect(run).toHaveBeenCalledTimes(1);
  });

  it("says its view is open while it is, keeps the class it was given, and leaves the key out when it has none", async () => {
    const run = vi.fn();
    await show(<TipButton label="Turn off activity view" keys="" pressed icon="bell" className="bell-button" onClick={run} />);
    const button = host.querySelector<HTMLButtonElement>("button.icon.bell-button")!;
    expect(button.classList.contains("tip-button")).toBe(true);
    expect(button.getAttribute("aria-pressed")).toBe("true");
    expect(button.querySelector('[role="tooltip"]')!.textContent).toBe("Turn off activity view");
    expect(button.querySelector("kbd")).toBeNull();
    await act(async () => button.click());
    expect(run).toHaveBeenCalledTimes(1);
  });
});

describe("the sidebar's foot", () => {
  type NodeLine = { text: string; tone: "ok" | "warn"; detail: string };
  const draw = (node: NodeLine | null, airgapped: { level: string; source: string } | null, advisor: { state: string; text: string } | null = null) =>
    show(<SidebarFoot node={node} airgapped={airgapped} advisor={advisor} />);
  const line = () => host.querySelector<HTMLElement>(".node-status");

  it("says how the node is, with what is wrong on hover, beside the air-gap mark and the advisor's state (test gap #3545)", async () => {
    await draw({ text: "Node degraded · qwen3.8-27b · idle", tone: "warn", detail: "GPU: 74 °C" }, { level: "on", source: "/airgapped on" }, { state: "off", text: "off" });
    const foot = host.querySelector<HTMLElement>(".sidebar-foot")!;
    expect(foot.getAttribute("role")).toBe("contentinfo");
    expect(foot.getAttribute("aria-label")).toBe("Node status");
    expect(line()!.className).toBe("node-status warn");
    expect(line()!.textContent).toBe("Node degraded · qwen3.8-27b · idle");
    expect(line()!.getAttribute("title")).toBe("GPU: 74 °C");
    expect(line()!.querySelector(".status-dot-inline")!.getAttribute("aria-hidden")).toBe("true");
    const mark = host.querySelector<HTMLElement>(".airgap-mark")!;
    expect(mark.textContent).toBe("Air-gapped");
    expect(mark.getAttribute("title")).toBe("/airgapped on");
    expect(mark.querySelector(".icon-shield")!.getAttribute("width")).toBe("12");
    expect(host.querySelector(".advisor-line.off[role='status']")!.textContent).toBe("Advisor: off");
    expect([...foot.children].map((child) => child.className)).toEqual(["node-status warn", "airgap-mark", "advisor-line off"]);
  });

  it("follows the node from one answer to the next", async () => {
    await draw({ text: "Node ok · idle", tone: "ok", detail: "The node of this window" }, null);
    expect(line()!.className).toBe("node-status ok");
    expect(line()!.textContent).toBe("Node ok · idle");
    expect(host.querySelector(".airgap-mark")).toBeNull();
    await draw({ text: "Node down · idle", tone: "warn", detail: "nvidia-smi: not found" }, { level: "on", source: "config.toml" });
    expect(line()!.className).toBe("node-status warn");
    expect(line()!.textContent).toBe("Node down · idle");
    expect(line()!.getAttribute("title")).toBe("nvidia-smi: not found");
    expect(host.querySelector(".airgap-mark")!.textContent).toBe("Air-gapped");
  });

  it("is not drawn when there is nothing to say", async () => {
    await show(<SidebarFoot node={null} airgapped={null} />);
    expect(host.innerHTML).toBe("");
  });

  it("is drawn for the status button beside it, under the node's line, and that button still opens its menu there", async () => {
    await show(<SidebarFoot node={{ text: "Node ok · idle", tone: "ok", detail: "The node of this window" }} airgapped={null}>
      <StatusButton lines={statusLines({ working: 0, monitor: null, airgap: null, usage: { used: 450, window: 1000, percent: 45 }, onCompress: null })} />
    </SidebarFoot>);
    const foot = host.querySelector<HTMLElement>(".sidebar-foot")!;
    expect(foot.getAttribute("role")).toBe("contentinfo");
    expect([...foot.children].map((child) => child.className)).toEqual(["node-status ok", "menu-anchor status-anchor"]);
    expect(foot.querySelector(".status-menu")).toBeNull();
    await act(async () => foot.querySelector<HTMLElement>(".status-button")!.click());
    expect(foot.querySelector('.status-menu[role="menu"]')).not.toBeNull();
  });
});
