// @vitest-environment happy-dom
// A slash command typed into the composer of the whole window and run with Enter (trackers #3352 and #3364).
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };
type BridgeOptions = {
  stallFirstInitialize?: boolean;
  /** What the main process keeps of the window's preferences, read at each start and written as the window changes them. */
  prefs?: Record<string, unknown>;
  /** What the app-server answers a method, beyond its answers below. */
  replies?: Record<string, unknown>;
};

const THREAD = {
  id: "thread-1", preview: "", cwd: "/scratch/ask/1", createdAt: 1, updatedAt: 1, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};
/** The home folder the main process names: `/chat` starts a chat with no project folder there. */
const HOME = "/home/owner";
/** What `plugin/list` answers: one marketplace, `alpha`, offering a plugin that is not installed. */
const MARKETPLACE = {
  name: "alpha", path: "/markets/one", interface: null,
  plugins: [{
    id: "widget@alpha", remotePluginId: null, version: "1.2.0", localVersion: null, name: "widget", shareContext: null,
    source: { type: "local", path: "/plugins/widget" }, installed: false, installedAt: null, enabled: false, installPolicy: "AVAILABLE",
    installPolicySource: null, mustShowInstallationInterstitial: null, authPolicy: "ON_INSTALL", availability: "AVAILABLE", disabledReason: null,
    eligiblePlanTypes: null, interface: null, keywords: [],
  }],
};

/** Every message the window sent its main process, by type. */
const toMain: string[] = [];

/** The main process and, behind `work/send`, the app-server: it answers every request it reads. */
function fakeBridge({ stallFirstInitialize = false, prefs = {}, replies = {} }: BridgeOptions = {}) {
  const requests: Request[] = [];
  const answers: Record<string, unknown> = {
    "thread/start": { thread: THREAD },
    "turn/start": { turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
    "thread/list": { data: [], nextCursor: null },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "config/read": { config: {} },
    "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] },
    "fs/readDirectory": { entries: [] },
    ...replies,
  };
  /** What the main process keeps of the preferences (prefs.ts): a write adds to it, a start reads it. */
  const kept = { ...prefs };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown; values?: Record<string, unknown> }) => {
      toMain.push(message.type);
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: null };
      if (message.type === "app/home") return HOME;
      if (message.type === "prefs/read") return { ...kept };
      if (message.type === "prefs/write") return Object.assign(kept, message.values);
      if (message.type === "mcpb/list") return [];
      if (message.type === "work/send") {
        const request = message.message as Request;
        if (request.id === undefined || !request.method) return undefined;
        requests.push(request);
        if (stallFirstInitialize && request.method === "initialize" && requests.length === 1) return undefined;
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
          data: { channel: "work://message", payload: { id: request.id, result: answers[request.method] ?? {} } },
        })));
        return undefined;
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;
  return requests;
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  localStorage.clear();
  window.location.hash = "";
  toMain.length = 0;
  // The window also asks its origin for things a desktop app serves itself; none of them matter here.
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  window.location.hash = "";
  vi.unstubAllGlobals();
});

/** Sets a textarea the way typing does, so React sees the change. */
function type(textarea: HTMLTextAreaElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  setter.call(textarea, text);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
}

/** Types a slash command the way a keyboard does, the caret at its end: that opens the command menu under it. */
function typeCommand(textarea: HTMLTextAreaElement, command: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  setter.call(textarea, command);
  textarea.setSelectionRange(command.length, command.length);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
}

/** Presses a key on the textarea as a keyboard does. */
function press(textarea: HTMLTextAreaElement, key: string): void {
  textarea.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
}

describe("a slash command typed into the composer", () => {
  /** The window started on its home screen, its composer ready; what reached the app-server is `requests`. */
  const ready = async (options: BridgeOptions) => {
    const requests = fakeBridge(options);
    await act(async () => root.render(<App />));
    const textarea = await vi.waitFor(() => {
      const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
      expect(found).not.toBeNull();
      return found!;
    });
    await vi.waitFor(() => expect(requests.map((r) => r.method)).toContain("thread/list"));
    return { requests, textarea };
  };
  const composer = () => host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
  const started = (requests: Request[], method: string) => requests.filter((r) => r.method === method);

  it("/chat starts a chat with no project folder: in the home folder, where the first message starts the thread (#3352)", async () => {
    const { requests, textarea } = await ready({
      prefs: { welcomed: true },
      replies: { "thread/start": { thread: { ...THREAD, cwd: HOME } } },
    });
    // A new question in Ask, and no folder for a chat yet.
    expect(host.querySelector(".work.view-work")).toBeNull();
    expect(host.querySelector(".work-empty p")).toBeNull();

    await act(async () => typeCommand(textarea, "/chat"));
    expect(host.querySelector(".completions")?.textContent).toContain("/chat");
    await act(async () => press(textarea, "Enter"));

    // Work's empty chat, in the folder the main process named; a thread starts only once something is said.
    await vi.waitFor(() => expect(host.querySelector(".work-empty p")?.textContent).toBe(HOME));
    expect(host.querySelector(".work.view-work")).not.toBeNull();
    expect(composer().value).toBe("");
    expect(toMain).toContain("app/home");
    expect([...started(requests, "thread/start"), ...started(requests, "turn/start")]).toEqual([]);

    // The first message starts the chat there: the thread's folder is the home folder, and it joins no project.
    await act(async () => type(composer(), "what is in my home folder?"));
    await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
    await vi.waitFor(() => expect(requests.map((r) => r.method)).toContain("turn/start"));
    expect(started(requests, "thread/start")).toHaveLength(1);
    expect(started(requests, "thread/start")[0].params).toMatchObject({ cwd: HOME, model: "test-model" });
    expect(started(requests, "thread/start")[0].params).not.toHaveProperty("projectId");
  });

  it("/plugins installs a plugin and, once confirmed, removes its marketplace (#3364)", async () => {
    const confirm = vi.fn(() => true);
    vi.stubGlobal("confirm", confirm);
    const detail = { summary: MARKETPLACE.plugins[0], description: "", skills: [], mcpServers: [], hooks: [], apps: [] };
    const { requests, textarea } = await ready({
      prefs: { welcomed: true },
      replies: { "plugin/list": { marketplaces: [MARKETPLACE] }, "plugin/read": { plugin: detail } },
    });
    await act(async () => typeCommand(textarea, "/plugins"));
    await act(async () => press(textarea, "Enter"));
    const find = (selector: string) => host.querySelector<HTMLButtonElement>(`.extensions-page ${selector}`);
    await vi.waitFor(() => expect(find('button[aria-label="Install widget"]')).not.toBeNull());

    await act(async () => find('button[aria-label="Install widget"]')!.click());
    await vi.waitFor(() => expect(find(".plugin-detail-card button.primary")).not.toBeNull());
    await act(async () => find(".plugin-detail-card button.primary")!.click());
    await vi.waitFor(() => expect(started(requests, "plugin/install").map((r) => r.params)).toEqual([{ marketplacePath: "/markets/one", pluginName: "widget" }]));

    await vi.waitFor(() => expect(find('button[aria-label="Remove the marketplace alpha"]')).not.toBeNull());
    await act(async () => find('button[aria-label="Remove the marketplace alpha"]')!.click());
    expect(confirm).toHaveBeenCalledOnce();
    await vi.waitFor(() => expect(started(requests, "marketplace/remove").map((r) => r.params)).toEqual([{ marketplaceName: "alpha" }]));
  });

  it("/chat after New chat in this project starts in the home folder, in no project (bug #3845)", async () => {
    window.location.hash = "#work";
    const project = { id: "project-1", name: "Retry", position: 0, metadata: {}, sources: [{ type: "localDirectory", path: "/scratch/project" }], roots: [{ path: "/scratch/project" }] };
    const { requests } = await ready({
      prefs: { welcomed: true },
      replies: { "project/list": { data: [project] }, "thread/start": { thread: { ...THREAD, cwd: HOME } } },
    });
    const inProject = await vi.waitFor(() => {
      const found = host.querySelector<HTMLButtonElement>('button[aria-label="Project Retry"]');
      expect(found).not.toBeNull();
      return found!;
    });
    await act(async () => { inProject.click(); });
    await act(async () => { host.querySelector<HTMLButtonElement>('.menu[aria-label="Project Retry"] button')!.click(); });

    await act(async () => typeCommand(composer(), "/chat"));
    await act(async () => press(composer(), "Enter"));
    await vi.waitFor(() => expect(host.querySelector(".work-empty p")?.textContent).toBe(HOME));
    await act(async () => type(composer(), "where does this go?"));
    await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
    await vi.waitFor(() => expect(started(requests, "thread/start")).toHaveLength(1));
    expect(started(requests, "thread/start")[0].params).toMatchObject({ cwd: HOME });
    expect(started(requests, "thread/start")[0].params).not.toHaveProperty("projectId");
  });

  it("/plugins opens the plugins: one to install, a marketplace to remove, and Add a marketplace (#3364)", async () => {
    const { requests, textarea } = await ready({ prefs: { welcomed: true }, replies: { "plugin/list": { marketplaces: [MARKETPLACE] } } });
    /** Skills and tools, once the command has opened it. */
    const page = () => host.querySelector<HTMLElement>(".extensions-page");
    expect(page()).toBeNull();

    await act(async () => typeCommand(textarea, "/plugins"));
    expect(host.querySelector(".completions")?.textContent).toContain("/plugins");
    await act(async () => press(textarea, "Enter"));

    // Skills and tools, open on its Plugins tab: the page read the server's plugins.
    await vi.waitFor(() => expect(page()).not.toBeNull());
    expect(page()!.querySelector(".page-title h2")?.textContent).toBe("Plugins");
    expect(page()!.querySelector('.review-scopes[aria-label="Kinds"] [aria-pressed="true"]')?.textContent).toBe("Plugins");
    expect(page()!.querySelector('.plugin-kinds [aria-pressed="true"]')?.textContent).toBe("Plugins");
    expect(page()!.querySelector('input[aria-label="Search plugins"]')).not.toBeNull();
    expect(composer().value).toBe("");

    // What the server offers is on the page, from its own answer to `plugin/list`: a plugin to install, its marketplace to remove.
    await vi.waitFor(() => expect(page()!.querySelector('button[aria-label="Install widget"]')).not.toBeNull());
    expect(requests.map((r) => r.method)).toContain("plugin/list");
    expect(page()!.querySelector(".plugin-card .card-title")?.textContent).toBe("widget 1.2.0");
    expect(page()!.querySelector('button[aria-label="Remove the marketplace alpha"]')).not.toBeNull();
    // And Add › Add a marketplace opens the form that sends `marketplace/add`.
    await act(async () => page()!.querySelector<HTMLButtonElement>('button[aria-label="Add a plugin or a server"]')!.click());
    const addMarket = page()!.querySelector<HTMLButtonElement>('[role="menuitem"]');
    expect(addMarket?.textContent).toBe("Add a marketplace");
    await act(async () => addMarket!.click());
    const form = page()!.querySelector<HTMLElement>('section[aria-label="Add a marketplace"]');
    expect(form?.hidden).toBe(false);
    expect(form?.querySelector('input[aria-label="Marketplace source"]')).not.toBeNull();
    // A source given there leaves for the server as `marketplace/add`.
    const source = form!.querySelector<HTMLInputElement>('input[aria-label="Marketplace source"]')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(source, "owner/repo");
      source.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => form!.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    await vi.waitFor(() => expect(requests.map((r) => r.method)).toContain("marketplace/add"));
    expect(started(requests, "marketplace/add")[0].params).toEqual({ source: "owner/repo" });
    expect([...started(requests, "thread/start"), ...started(requests, "turn/start")]).toEqual([]);
  });
});
