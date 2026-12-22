// @vitest-environment happy-dom
// The home screen and the shell around it (tracker #972): the row over the window, a header with an open chat's name
// only, the title without its explanation, an empty Projects list, and the pages' own sidebars.
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// App reads which host it runs in once, when it is loaded.
vi.hoisted(() => { window.ragonWindowType = "electron"; });

import { App } from "./App";
import { DeskHeaderSwitch } from "./DeskView";
import { StartRow } from "./StartRow";
import { TitleRow } from "./TitleRow";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string };
type Sent = { type: string; message?: Request; name?: string };

/** The desktop app's main process with an app-server that answers `answers`; what the page sent it. */
function desktop(answers: Record<string, unknown> = {}): Sent[] {
  const sent: Sent[] = [];
  const all: Record<string, unknown> = {
    "thread/list": { data: [], nextCursor: null }, "permissionProfile/list": { data: [] }, "model/list": { data: [] }, "config/read": { config: {} },
    "configRequirements/read": { requirements: null }, "collaborationMode/list": { data: [] }, "fs/readDirectory": { entries: [] }, ...answers,
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: Sent) => {
      sent.push(message);
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: null };
      if (message.type === "night/list") return { tasks: [{ id: "n1", repo: "/scratch/fetcher", task: "Tidy the parser\nand its tests", status: "queued", branch: null, test: null, on: null, at: null, result: null }], reports: [] };
      if (message.type === "night/every-list") return [{ id: "r1", repo: "/scratch/site", task: "Check the links", test: null, cadence: "daily", weekday: null, days: null, every: null, day: null, lastQueued: null, lastError: null }];
      if (message.type === "night/archive") return { tasks: [], reports: [] };
      if (message.type === "mcpb/list") return [];
      const request = message.message;
      if (message.type === "work/send" && request?.method && request.id !== undefined) {
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
          data: { channel: "work://message", payload: { id: request.id, result: all[request.method] ?? {} } },
        })));
      }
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
const show = (element: ReactElement) => act(async () => root.render(element));
const find = (selector: string, text = "") => [...host.querySelectorAll<HTMLElement>(selector)].find((entry) => (entry.textContent ?? "").includes(text) || entry.getAttribute("aria-label") === text);
const click = (selector: string, text = "") => act(async () => find(selector, text)!.click());
const open = async () => {
  await show(<App />);
  await vi.waitFor(() => expect(host.querySelector(".composer textarea")).not.toBeNull());
};

describe("the home screen", () => {
  it("has a title alone: its explanation is a tooltip and the header is empty", async () => {
    desktop();
    await open();
    const hero = host.querySelector(".ask-empty")!;
    expect(hero.querySelector("p")).toBeNull();
    expect(hero.querySelector("h1")!.getAttribute("title")).toContain("answers in a folder of its own");
    expect(host.querySelector(".bar .title")).toBeNull();
    expect(host.querySelector(".composer textarea")!.getAttribute("placeholder")).toBe("Ask anything…");
  });

  it("lists no projects in faint words under Projects, whose + makes one", async () => {
    desktop();
    await open();
    expect(host.querySelector(".no-projects")!.textContent).toBe("No projects");
    expect(find(".section-head", "Projects")).toBeDefined();
    expect(host.querySelector(".nav-row.new-project-button")).toBeNull();
    await click(".section-head button", "New project");
    expect(host.querySelector('[role="dialog"][aria-label="New project"]')).not.toBeNull();
  });
});

describe("the row over the window", () => {
  it("holds the sidebar toggle, Back, Forward and the application's menus, each opened under its name", async () => {
    const sent = desktop();
    await open();
    const row = host.querySelector(".title-row")!;
    expect([...row.querySelectorAll(":scope > button")].map((button) => button.getAttribute("aria-label"))).toEqual(["Hide sidebar", "Back", "Forward"]);
    expect(host.querySelector(".bar .nav-button")).toBeNull();
    expect([...row.querySelectorAll('[role="menuitem"]')].map((name) => name.textContent)).toEqual(["File", "Edit", "View", "Help"]);
    await click('.title-row [role="menuitem"]', "View");
    expect(sent.find((message) => message.type === "app/menu")).toEqual({ type: "app/menu", name: "View", x: 0, y: 0 });
  });

  it("leaves the menus to the system's menu bar on a Mac", async () => {
    await show(<TitleRow mac onMenu={vi.fn()} onMaximize={vi.fn()}><i /></TitleRow>);
    expect(host.querySelector('[role="menubar"]')).toBeNull();
  });
});

describe("a page's sidebar", () => {
  it("is Scheduled's own while Scheduled is open: New task and what is still to run", async () => {
    desktop();
    await open();
    await click(".rail-button", "Scheduled");
    await vi.waitFor(() => expect(host.querySelectorAll(".page-side-entry")).toHaveLength(2));
    const side = host.querySelector(".page-side")!;
    expect(side.querySelector("h2")!.textContent).toBe("Scheduled");
    expect([...side.querySelectorAll(".page-side-name")].map((name) => name.textContent)).toEqual(["Tidy the parser", "Check the links"]);
    expect(side.querySelector(".page-side-line")!.textContent).toBe("fetcher · queued");
    expect(host.querySelector<HTMLElement>(".sidebar-body[hidden] .new-question")).not.toBeNull();
    await click(".page-side .nav-row", "New task");
    expect(host.querySelector('[role="dialog"][aria-label="Schedule a task"]')).not.toBeNull();
  });

  it("is Customize's own while Customize is open: Plugins, Skills and what is installed; the chats come back after", async () => {
    desktop({
      "skills/list": { data: [{ skills: [{ name: "write-tests", path: "/s/write-tests", description: "Tests", enabled: true, scope: "user" }] }] },
      "plugin/list": { marketplaces: [{ name: "team", path: null, plugins: [{ id: "lint@team", name: "lint", installed: true, enabled: true }] }] },
    });
    await open();
    await click(".rail-button", "Customize");
    await vi.waitFor(() => expect(host.querySelectorAll(".page-side-entry")).toHaveLength(2));
    const side = host.querySelector(".page-side")!;
    expect(side.querySelector('[aria-current="page"]')!.textContent).toBe("Skills");
    await click(".page-side .nav-row", "Plugins");
    expect(side.querySelector('[aria-current="page"]')!.textContent).toBe("Plugins");
    expect(host.querySelector(".extensions-page h2")!.textContent).toBe("Plugins");
    await click(".page-close");
    expect(host.querySelector(".page-side")).toBeNull();
    expect(host.querySelector(".sidebar-body[hidden]")).toBeNull();
  });
});

describe("small controls", () => {
  it("shows a folder's view switch as an icon that keeps its name", async () => {
    await show(<DeskHeaderSwitch mode="code" onToggle={vi.fn()} />);
    const button = host.querySelector("button")!;
    expect(button.textContent).toBe("");
    expect(button.getAttribute("aria-label")).toBe("Show as files");
    expect(button.classList.contains("bar-action")).toBe(true);
  });

  it("draws the tray's icons at 16px", async () => {
    const noop = () => undefined;
    await show(<StartRow mode="local" onMode={noop} nodes={[]} onNode={noop} onLocation={noop} projects={[]} project={null} folder="" onChoose={noop} onNewProject={noop} onAddFolder={noop} />);
    expect([...host.querySelectorAll(".start-row .chip > svg:first-child")].map((icon) => icon.getAttribute("width"))).toEqual(["16", "16"]);
  });
});
