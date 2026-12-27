// @vitest-environment happy-dom
// The slash commands /archive, /model, /skills, /apps and /mcp, typed into the composer of the whole window
// (trackers #3277, #3282, #3293, #3316, #3309).
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };

const THREAD = {
  id: "thread-1", preview: "", cwd: "/scratch/ask/1", createdAt: 1, updatedAt: 1, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};
/** A project folder: the one of the chat the slash commands are typed into. */
const FOLDER = "/scratch/project";
/** That chat's last turn, as `thread/resume` gives it: stopped, so the window shows it. */
const STOPPED_TURN = { id: "turn-1", items: [], status: "interrupted", error: null };

/**
 * The main process and, behind `work/send`, the app-server: it answers every request it reads.
 * `answers` is what the app-server says beyond the usual, and `main` what the main process says
 * beyond `work/start` and a window opened on nothing.
 */
function fakeBridge({ stallFirstInitialize = false, answers: more = {}, main = {} }: {
  stallFirstInitialize?: boolean; answers?: Record<string, unknown>; main?: Record<string, unknown>;
} = {}) {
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
    ...more,
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown }) => {
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (Object.prototype.hasOwnProperty.call(main, message.type)) return main[message.type];
      if (message.type === "work/target") return { cwd: null };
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
  vi.unstubAllGlobals();
});

/** Sets a textarea the way typing does, the caret left after the text, so React sees the change. */
function type(textarea: HTMLTextAreaElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  setter.call(textarea, text);
  textarea.setSelectionRange(text.length, text.length);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
}

/** Sets an input the way typing does, so React sees the change. */
function fill(input: HTMLInputElement, text: string): void {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, text);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

/** The one button inside `within` that reads `text`. */
function button(within: ParentNode, text: string): HTMLButtonElement {
  const found = Array.from(within.querySelectorAll<HTMLButtonElement>("button")).find((entry) => entry.textContent?.trim() === text);
  if (!found) throw new Error(`No button reads "${text}"`);
  return found;
}

/**
 * The window with one chat of FOLDER open, as it is for someone who types a slash command: the main
 * process says the window was opened on that chat, and the app-server answers `answers` beyond the
 * usual. Resolves with the composer and every request the app-server is asked.
 */
async function openChat(answers: Record<string, unknown> = {}) {
  window.location.hash = "#work";
  const requests = fakeBridge({
    answers: { "thread/resume": { thread: { ...THREAD, cwd: FOLDER, turns: [STOPPED_TURN] } }, ...answers },
    main: { "work/target": { cwd: FOLDER, thread: THREAD.id }, "prefs/read": { welcomed: true }, "mcpb/list": [] },
  });
  await act(async () => root.render(<App />));
  const textarea = await vi.waitFor(() => {
    const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
    expect(found).not.toBeNull();
    expect(host.querySelector(".turn-interrupted")).not.toBeNull();
    return found!;
  });
  return { textarea, requests };
}

/**
 * Types a slash command and presses Enter on it: typing leaves the `/` menu open on that one
 * command, and Enter takes it.
 */
async function slash(textarea: HTMLTextAreaElement, text: string): Promise<void> {
  await act(async () => type(textarea, text));
  await vi.waitFor(() => expect(Array.from(host.querySelectorAll(".completion-label"), (label) => label.textContent)).toEqual([text]));
  await act(async () => {
    textarea.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  });
}

/** The Customize page, once a command has opened it. */
function customizePage(): Promise<HTMLElement> {
  return vi.waitFor(() => {
    const found = host.querySelector<HTMLElement>(".extensions-page");
    expect(found).not.toBeNull();
    return found!;
  });
}

/** The name a page's switch shows as pressed, by the switch's name. */
function pressed(page: ParentNode, name: string): string | null | undefined {
  return page.querySelector(`nav[aria-label="${name}"] button[aria-pressed="true"]`)?.textContent;
}

describe("Slash commands typed into the composer", () => {
  /** What the app-server is asked of one method, in the order it was asked. */
  const asked = (requests: Request[], method: string) => requests.filter((request) => request.method === method).map((request) => request.params);

  it("archives the open chat when /archive is typed and Enter is pressed", async () => {
    const { textarea, requests } = await openChat();

    await slash(textarea, "/archive");

    await vi.waitFor(() => expect(asked(requests, "thread/archive")).toEqual([{ threadId: THREAD.id }]));
    // The chat is closed in the window, its words were not asked of the model, and the composer is empty.
    await vi.waitFor(() => expect(host.querySelector(".turn-interrupted")).toBeNull());
    expect(asked(requests, "turn/start")).toEqual([]);
    expect(textarea.value).toBe("");
  });

  it("opens the model and effort choices when /model is typed and Enter is pressed, and keeps the effort chosen there", async () => {
    const model = {
      id: "test-model", model: "test-model", displayName: "Fixture 27B", description: "The model the stand-in serves",
      supportedReasoningEfforts: [{ reasoningEffort: "low", description: "" }, { reasoningEffort: "high", description: "" }],
      defaultReasoningEffort: "high", inputModalities: ["text", "image"], hidden: false,
    };
    const { textarea } = await openChat({ "model/list": { data: [model] } });
    expect(host.querySelector(".model-menu")).toBeNull();

    await slash(textarea, "/model");

    // The menu the model chip opens: the model, marked as the one in use, and how hard it may think.
    const menu = await vi.waitFor(() => {
      const found = host.querySelector<HTMLElement>(".model-menu");
      expect(found).not.toBeNull();
      return found!;
    });
    expect(menu.getAttribute("aria-label")).toBe("Model and effort");
    expect(Array.from(menu.querySelectorAll("h3"), (heading) => heading.textContent)).toEqual(["Select model", "Reasoning effort"]);
    expect(Array.from(menu.querySelectorAll("button"), (entry) => [entry.textContent?.trim(), entry.getAttribute("aria-checked")])).toEqual([
      ["Fixture 27B", "true"], ["Low", "false"], ["High (default)", "true"],
    ]);
    // Choosing there: the menu closes, and the chip under the message says what was chosen.
    await act(async () => button(menu, "Low").click());
    await vi.waitFor(() => expect(host.querySelector(".model-menu")).toBeNull());
    expect(host.querySelector(".model-chip")?.getAttribute("aria-expanded")).toBe("false");
    expect(host.querySelector(".model-chip")?.getAttribute("aria-label")).toBe("Model and effort: Fixture 27B · Low");
  });

  it("sends the next turn to the model chosen under /model (#3282)", async () => {
    const offered = (id: string, displayName: string) => ({
      id, model: id, displayName, description: "", supportedReasoningEfforts: [], defaultReasoningEffort: "high", inputModalities: ["text"], hidden: false,
    });
    const { textarea, requests } = await openChat({ "model/list": { data: [offered("test-model", "Fixture 27B"), offered("other-model", "Other 9B")] } });

    await slash(textarea, "/model");
    const menu = await vi.waitFor(() => {
      const found = host.querySelector<HTMLElement>(".model-menu");
      expect(found).not.toBeNull();
      return found!;
    });
    await act(async () => button(menu, "Other 9B").click());
    await vi.waitFor(() => expect(host.querySelector(".model-chip")?.getAttribute("aria-label")).toContain("Other 9B"));

    await act(async () => type(host.querySelector<HTMLTextAreaElement>(".composer textarea")!, "and now?"));
    await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
    await vi.waitFor(() => expect(asked(requests, "turn/start")).toHaveLength(1));
    expect(asked(requests, "turn/start")[0]).toMatchObject({ model: "other-model" });
  });

  it("shows the skills the chat's folder can use when /skills is typed and Enter is pressed", async () => {
    const skill = { name: "release-notes", description: "Write the release notes from the commits.", path: `${FOLDER}/.agents/skills/release-notes/SKILL.md`, scope: "repo", enabled: true };
    const { textarea, requests } = await openChat({ "skills/list": { data: [{ skills: [skill] }] } });
    expect(host.querySelector(".extensions-page")).toBeNull();

    await slash(textarea, "/skills");

    const page = await customizePage();
    expect(page.querySelector("h2")?.textContent).toBe("Skills");
    expect(pressed(page, "Kinds")).toBe("Skills");
    // The skills are asked for by the chat's folder, and the folder's skill is a card that says it is on.
    expect(asked(requests, "skills/list")).toContainEqual({ cwds: [FOLDER] });
    const card = await vi.waitFor(() => {
      const found = page.querySelector<HTMLElement>(".skill-card");
      expect(found).not.toBeNull();
      return found!;
    });
    expect(card.querySelector(".card-title")?.textContent).toBe("Release Notes");
    expect(card.querySelector(".card-text")?.textContent).toBe(skill.description);
    expect(card.querySelector(".card-button")?.getAttribute("aria-pressed")).toBe("true");
    expect(card.querySelector(".card-button")?.getAttribute("title")).toBe("On · this project's");
  });

  it("lists the apps and whether each is on when /apps is typed and Enter is pressed", async () => {
    const apps = [
      { id: "gmail", name: "Gmail", description: "Read mail", isAccessible: true, isEnabled: true },
      { id: "drive", name: "Drive", description: "Read files, upload files", isAccessible: false, isEnabled: false },
    ];
    const { textarea } = await openChat({ "app/list": { data: apps } });

    await slash(textarea, "/apps");

    const page = await customizePage();
    expect(pressed(page, "Plugin kinds")).toBe("Apps");
    await vi.waitFor(() => expect(Array.from(page.querySelectorAll("table.shortcut-table tbody tr"), (row) => Array.from(row.querySelectorAll("td"), (cell) => cell.textContent))).toEqual([
      ["Gmail", "Read mail", "signed in", "Turn off"],
      ["Drive", "Read files, upload files", "not signed in", "Turn on"],
    ]));
  });

  it("shows the MCP servers and their tools when /mcp is typed and Enter is pressed, and adds one", async () => {
    const server = { name: "notes", runtimeStatus: "connected", tools: { read_note: {}, write_note: {} }, toolsError: null, authStatus: "unsupported", pluginId: null, httpOrigin: null };
    const { textarea, requests } = await openChat({ "mcpServerStatus/list": { data: [server] } });

    await slash(textarea, "/mcp");

    const page = await customizePage();
    expect(pressed(page, "Plugin kinds")).toBe("MCP servers");
    // The server the app-server listed, running, with its tools behind a button of their number.
    const row = await vi.waitFor(() => {
      const found = page.querySelector<HTMLElement>("table.shortcut-table tbody tr");
      expect(found?.querySelector("strong")?.textContent).toBe(server.name);
      return found!;
    });
    expect(Array.from(row.querySelectorAll("td"), (cell) => cell.textContent)).toEqual(["notes", "2 tools", "running", "Turn off"]);
    await act(async () => button(row, "2 tools").click());
    await vi.waitFor(() => expect(Array.from(page.querySelectorAll("table.mcp-tools tbody tr td:first-child code"), (tool) => tool.textContent)).toEqual(["read_note", "write_note"]));
    expect(page.querySelector("table.mcp-tools")?.getAttribute("aria-label")).toBe("notes's tools");
    expect(Array.from(page.querySelectorAll("table.mcp-tools select"), (rule) => rule.getAttribute("aria-label"))).toEqual(["When read_note runs", "When write_note runs"]);

    // Add one: a name and a command, then the write that puts the server in config.toml.
    await act(async () => button(page, "Add an MCP server").click());
    const form = await vi.waitFor(() => {
      const found = page.querySelector<HTMLElement>(".mcp-add");
      expect(found).not.toBeNull();
      return found!;
    });
    expect(button(form, "Add").disabled).toBe(true);
    await act(async () => fill(form.querySelector<HTMLInputElement>('[aria-label="Server name"]')!, "weather"));
    await act(async () => fill(form.querySelector<HTMLInputElement>('[aria-label="Server command or URL"]')!, "npx"));
    expect(button(form, "Add").disabled).toBe(false);
    await act(async () => button(form, "Add").click());
    await vi.waitFor(() => expect(asked(requests, "config/value/write")).toEqual([
      { keyPath: "mcp_servers.weather", value: { command: "npx" }, mergeStrategy: "upsert" },
    ]));
    await vi.waitFor(() => expect(host.querySelector(".mcp-add")).toBeNull());
  });
});
