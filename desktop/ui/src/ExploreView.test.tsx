// @vitest-environment happy-dom
// The Explore page in the whole window with /airgapped on (#2087): its home, an item's sheet and what is installed,
// a chat started from it that is written and not sent, and the page with a server list that cannot be read.
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { readFileSync } from "node:fs";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { App } from "./App";

// Set before App.tsx is read: it asks for its host once.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };

const SKILL = {
  name: "release-notes", description: "Write the notes of a release.", path: "/home/owner/.codex/skills/release-notes/SKILL.md",
  scope: "user", enabled: true, pluginId: null,
};
const INSTRUCTIONS = "Read the log since the last tag, then write one line per change.";
const SERVER = { name: "ledger", runtimeStatus: "connected", tools: { find_entry: {} }, toolsError: null, authStatus: "unsupported", httpOrigin: null };

let requests: Request[];
let serversFail: boolean;
let outside: ReturnType<typeof vi.fn>;
let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  localStorage.clear();
  requests = [];
  serversFail = false;
  outside = vi.fn(async () => new Response("{}", { status: 404 }));
  vi.stubGlobal("fetch", outside);
  host = document.body.appendChild(document.createElement("div"));
  const answers: Record<string, unknown> = {
    "thread/list": { data: [], nextCursor: null },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "config/read": { config: {} },
    "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] },
    "fs/readDirectory": { entries: [] },
    "fs/readFile": { dataBase64: btoa(INSTRUCTIONS) },
    "skills/list": { data: [{ cwd: "/work/project", skills: [SKILL], errors: [] }] },
    "mcpServerStatus/list": { data: [SERVER], nextCursor: null },
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown }) => {
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/home/owner/.codex/ask" };
      if (message.type === "work/target") return { cwd: "/work/project", thread: null };
      if (message.type === "prefs/read" || message.type === "prefs/write") return {};
      if (message.type === "mcpb/list") return [];
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type === "work/airgapped") return { level: "on", source: "the test" };
      if (message.type !== "work/send") return null;
      const request = message.message as Request;
      if (request.id === undefined || !request.method) return undefined;
      requests.push(request);
      const reply = request.method === "mcpServerStatus/list" && serversFail
        ? { error: { code: -32000, message: "no list" } } : { result: answers[request.method] ?? {} };
      queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
        data: { channel: "work://message", payload: { id: request.id, ...reply } },
      })));
      return undefined;
    },
  } as unknown as typeof window.electronBridge;
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  window.location.hash = "";
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const page = () => host.querySelector<HTMLElement>('section.page[aria-label="Explore"]');
const sheet = () => host.querySelector<HTMLElement>('.explore-sheet[role="dialog"]');
/** The button in `within` whose text or label has `words`. */
const button = (within: ParentNode | null, words: string) =>
  [...(within?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((each) => `${each.getAttribute("aria-label") ?? ""} ${each.textContent}`.includes(words));
const press = async (within: ParentNode | null, words: string) => {
  const found = button(within, words);
  expect(found, words).toBeDefined();
  await act(async () => found!.click());
};
/** Opens Explore from the rail's More menu. */
const explore = async () => {
  await press(host.querySelector(".rail-more"), "More");
  await press(host.querySelector(".rail-menu"), "Explore");
  await vi.waitFor(() => expect(page()).not.toBeNull());
};
const composer = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")?.value;

it("renders_three_local_explore_screens_and_prefills_chat_with_zero_network", async () => {
  window.location.hash = "#work";
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(host.querySelector(".work.view-work .composer textarea")).not.toBeNull());
  outside.mockClear();

  // The home: starter tasks of Ask and Work beside what is installed, narrowed by a kind and by words.
  await explore();
  await vi.waitFor(() => expect(button(page(), "ledger")).toBeDefined());
  expect(button(page(), "Release Notes")).toBeDefined();
  expect(button(page(), "Compare two options")).toBeDefined();
  expect(button(page(), "Get to know this project")).toBeDefined();
  await press(page()!.querySelector('[aria-label="Kinds"]'), "Ask");
  expect(button(page(), "Compare two options")).toBeDefined();
  expect(button(page(), "Get to know this project")).toBeUndefined();
  expect(button(page(), "Release Notes")).toBeUndefined();
  await press(page()!.querySelector('[aria-label="Kinds"]'), "All");
  const search = page()!.querySelector<HTMLInputElement>('input[type="search"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(search, "release");
    search.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(button(page(), "Compare two options")).toBeUndefined();

  // An item's sheet: a skill's own instructions. Escape closes the sheet, not the page.
  await press(page(), "Release Notes");
  await vi.waitFor(() => expect(sheet()?.textContent).toContain(INSTRUCTIONS));
  await act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); });
  expect(sheet()).toBeNull();
  expect(page()).not.toBeNull();

  // What is installed, with the way to the files of the answers.
  await press(page()!.querySelector('[aria-label="Views"]'), "Installed");
  expect(button(page(), "Release Notes")).toBeDefined();
  expect(button(page(), "ledger")).toBeDefined();
  expect(button(page(), "Compare two options")).toBeUndefined();
  await press(page(), "Files from answers");
  expect(host.querySelector('.ask-files[role="dialog"]')).not.toBeNull();
  await press(host.querySelector(".ask-files"), "Close");

  // The servers cannot be listed: the starter tasks stay, and Retry reads the list again.
  serversFail = true;
  await explore();
  await vi.waitFor(() => expect(page()!.querySelector('[role="alert"]')).not.toBeNull());
  expect(button(page(), "Get to know this project")).toBeDefined();
  expect(button(page(), "Release Notes")).toBeDefined();
  serversFail = false;
  await press(page()!.querySelector('[role="alert"]'), "Retry");
  await vi.waitFor(() => expect(button(page(), "ledger")).toBeDefined());
  expect(page()!.querySelector('[role="alert"]')).toBeNull();

  // Start chat writes the words into the composer of the right side, after what was there, and sends nothing.
  await press(page(), "Get to know this project");
  const words = sheet()!.querySelector("pre")!.textContent!;
  expect(words.length).toBeGreaterThan(20);
  expect(sheet()!.textContent).toContain("project folder");
  await press(sheet(), "Start chat");
  expect(page()).toBeNull();
  expect(host.querySelector(".work.view-work")).not.toBeNull();
  expect(composer()).toBe(words);
  await explore();
  await press(page(), "Release Notes");
  await press(sheet(), "Start chat");
  expect(composer()).toBe(`${words}\n\n$release-notes `);
  await explore();
  await press(page(), "Compare two options");
  const question = sheet()!.querySelector("pre")!.textContent!;
  await press(sheet(), "Start chat");
  await vi.waitFor(() => expect(host.querySelector(".work.view-ask")).not.toBeNull());
  expect(composer()).toBe(question);

  expect(requests.filter(({ method }) => method === "thread/start" || method === "turn/start")).toEqual([]);
  expect(outside).not.toHaveBeenCalled();
}, 30_000);

it("opens all three Explore screens from the drawer of a narrow window, where the rail is not shown", async () => {
  // 800 x 860 at 125 % text is 640 wide: no rail, and the chats are in a drawer.
  vi.spyOn(window, "matchMedia").mockImplementation((query) => ({ matches: query.includes("max-width"), media: query, addEventListener: () => {}, removeEventListener: () => {} }) as unknown as MediaQueryList);
  for (const side of ["#ask", "#work"]) {
    window.location.hash = side;
    root = createRoot(host);
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(host.querySelector(`.work.view-${side.slice(1)} .composer textarea`)).not.toBeNull());
    const drawer = host.querySelector<HTMLButtonElement>(".menu-toggle")!;
    await act(async () => drawer.click());
    expect(host.querySelector(".menu-toggle")!.getAttribute("aria-expanded")).toBe("true");
    await press(host.querySelector(".sidebar-body:not([hidden])"), "Explore");
    await vi.waitFor(() => expect(page()).not.toBeNull());
    // The drawer does not stay over the page.
    expect(host.querySelector('.menu-toggle[aria-expanded="true"]')).toBeNull();
    await vi.waitFor(() => expect(button(page(), "Release Notes")).toBeDefined());
    await press(page(), "Release Notes");
    await vi.waitFor(() => expect(sheet()?.textContent).toContain(INSTRUCTIONS));
    await press(sheet(), "Close");
    await press(page()!.querySelector('[aria-label="Views"]'), "Installed");
    expect(button(page(), "Release Notes")).toBeDefined();
    expect(button(page(), "Compare two options")).toBeUndefined();
    if (side === "#ask") act(() => root.unmount());
  }
  // The entry is shown exactly where the rail is not.
  const styles = readFileSync("src/styles/p20-menus-foot-home.css", "utf8");
  expect(styles).toMatch(/@media \(max-width: 760px\) \{[^@]*\.rail \{ display: none; \}[^@]*\.nav-row\.explore-entry \{ display: flex; \}/);
  expect(styles).toMatch(/^\.nav-row\.explore-entry \{ display: none; \}/m);
}, 30_000);
