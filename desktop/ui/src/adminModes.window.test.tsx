// @vitest-environment happy-dom
// The Ask, Work and Admin buttons in the whole window (#3579): each click is read from the view that comes
// up, not from the button's own look alone. Only the desktop app's main process is stood in for.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import type { AccountState } from "./account";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const admin = {
  reachable: true, accounts: true, local: false, signedIn: true, user: "ada", role: "admin", node: "box", primary: "box", apiKey: false, text: {},
} as unknown as AccountState;
const answers: Record<string, unknown> = {
  "thread/list": { data: [], nextCursor: null },
  "permissionProfile/list": { data: [] },
  "model/list": { data: [] },
  "config/read": { config: {} },
  "configRequirements/read": { requirements: null },
  "collaborationMode/list": { data: [] },
  "fs/readDirectory": { entries: [] },
};
const main = async (message: Record<string, unknown>): Promise<unknown> => {
  const type = String(message.type);
  if (type === "work/send") {
    const request = message.message as { id?: number; method?: string } | undefined;
    if (request?.id !== undefined && request.method) queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
      data: { channel: "work://message", payload: { id: request.id, result: answers[request.method!] ?? {} } },
    })));
    return undefined;
  }
  // No Admin grant behind this window: Admin shows its connection screen, which has the same buttons.
  if (type.startsWith("admin/")) throw new Error("no grant");
  switch (type) {
    case "account/state": return admin;
    case "account/adminState": return { wants: null };
    case "work/start": return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
    case "work/target": return { cwd: "/work/project", thread: null };
    case "prefs/read": return { welcomed: true, pinnedThreads: [], summarizeThreads: false };
    case "prefs/write": return message.values;
    case "app/home": return "/home/me";
    case "env/list": return { found: [], problems: [] };
    case "night/list": return { tasks: [], reports: [] };
    case "night/status": return { timer: "off", window: null };
    default: return null;
  }
};

let root: Root;
let host: HTMLElement;

/** The view on screen: the chat window says whether it is Ask's or Work's; Admin is its connection screen. */
const shown = () => {
  const chat = host.querySelector(".work");
  if (chat) return chat.classList.contains("view-ask") ? "ask" : chat.classList.contains("view-work") ? "work" : "other";
  return host.querySelector("#primary-connection, section h1") ? "admin" : "none";
};
const click = async (selector: string, name: string) => {
  const button = await vi.waitFor(() => {
    const found = [...host.querySelectorAll<HTMLElement>(selector)].find(each => each.textContent?.startsWith(name));
    expect(found, `button ${name}`).toBeDefined();
    return found!;
  });
  await act(async () => button.click());
};
/** Admin's own mode buttons. */
const press = (name: string) => click("nav.views button", name);
/** The chat window's way to the other chat view: its mode menu. */
const choose = async (name: string) => {
  await click("button.mode-button", "");
  await click('[role="menuitemradio"]', name);
};
const toAdmin = () => click("button.admin-enter", "Admin");
const comesUp = (view: string) => vi.waitFor(async () => {
  await act(async () => {});
  expect(shown()).toBe(view);
}, 10_000);
const selected = () => [...host.querySelectorAll('nav.views button[aria-pressed="true"]')].map(each => each.textContent);

// The app reads which window it is in as it loads, so that is set first.
beforeAll(async () => {
  window.ragonWindowType = "electron";
  window.electronBridge = { sendMessageFromView: message => main(message as Record<string, unknown>) };
  await import("./App");
}, 60_000);
beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  window.history.replaceState(null, "", "?admin=dashboard");
  host = document.body.appendChild(document.createElement("div"));
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

it("brings up Ask, Work and Admin by their buttons", async () => {
  const { App } = await import("./App");
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await comesUp("admin");
  expect(selected()).toEqual(["Admin"]);

  await press("Ask");
  await comesUp("ask");

  await toAdmin();
  await comesUp("admin");

  await press("Work");
  await comesUp("work");

  await choose("Ask");
  await comesUp("ask");

  await choose("Work");
  await comesUp("work");

  await toAdmin();
  await comesUp("admin");
  expect(selected()).toEqual(["Admin"]);
});
