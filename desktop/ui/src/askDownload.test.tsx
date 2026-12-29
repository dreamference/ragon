// @vitest-environment happy-dom
// The browser's way to save an Ask answer's file (tracker #4813): the link's address, and the window
// of the web client, where the file's tab carries the link.
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { askDownloadHref } from "./ask";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const href = (name: string) => `/api/ask/download?thread=ask-1&name=${name}`;

describe("askDownloadHref", () => {
  it("names the question and the file relative to its folder", () => {
    const question = { id: "ask-1", cwd: "/scratch/ask/q-4813/" };
    expect(askDownloadHref(question, "/scratch/ask/q-4813/notes.txt")).toBe(href("notes.txt"));
    expect(askDownloadHref(question, "/scratch/ask/q-4813/out/a report.zip")).toBe(href("out%2Fa+report.zip"));
  });

  it("reads one Windows folder however it is spelled", () => {
    const question = { id: "ask-1", cwd: "\\\\?\\C:\\ragon\\ask\\q-4813" };
    expect(askDownloadHref(question, "c:\\Ragon\\ASK\\q-4813\\Out\\Report.zip")).toBe(href("Out%2FReport.zip"));
    expect(askDownloadHref(question, "C:/ragon/ask/q-4813/Report.zip")).toBe(href("Report.zip"));
  });

  it("offers nothing for a file that is not inside the question's folder", () => {
    const question = { id: "ask-1", cwd: "/scratch/ask/q-4813" };
    for (const file of ["/scratch/ask/q-4813-other/notes.txt", "/scratch/notes.txt", "/scratch/ask/q-4813"]) {
      expect(askDownloadHref(question, file), file).toBeUndefined();
    }
    expect(askDownloadHref({ id: "ask-1", cwd: "" }, "/scratch/notes.txt")).toBeUndefined();
  });
});

describe("Download on an Ask file's tab in the web client (#4813)", () => {
  const FOLDER = "/scratch/ask/q-4813";
  let host: HTMLDivElement;
  let root: Root;
  let airgap: "on" | "off";
  let ephemeral: boolean;
  let levelAsks: number;

  function installBridge(): void {
    const question = () => ({
      id: "ask-1", preview: "Make me a report", cwd: FOLDER, createdAt: 1, updatedAt: 1, name: null, turns: [],
      status: { type: "idle" }, modelProvider: "ragon", source: "vscode", ephemeral: false,
    });
    // Listed as a saved one, or "Files from answers" leaves it out; incognito is what opening it answers.
    const opened = () => ({ ...question(), ephemeral });
    window.electronBridge = {
      sendMessageFromView: async (message: { type: string; message?: unknown }) => {
        if (message.type === "account/state") return ACCOUNT_FREE_NODE;
        if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        if (message.type === "work/target") return { cwd: null };
        if (message.type === "work/airgapped") {
          levelAsks++;
          return { level: airgap, source: "the test" };
        }
        if (message.type !== "work/send") return null;
        const request = message.message as { id?: number; method?: string; params?: Record<string, unknown> };
        if (request.id === undefined || !request.method) return undefined;
        const answers: Record<string, unknown> = {
          "thread/list": { data: [question()], nextCursor: null },
          "thread/read": { thread: opened() },
          "thread/resume": { thread: opened() },
          "thread/turns/list": { data: [], nextCursor: null },
          "permissionProfile/list": { data: [] },
          "model/list": { data: [] },
          "config/read": { config: {} },
          "configRequirements/read": { requirements: null },
          "collaborationMode/list": { data: [] },
          "fs/readDirectory": {
            entries: request.params?.path === FOLDER ? ["notes.txt", "chart.png"].map((fileName) => ({ fileName, isFile: true, isDirectory: false })) : [],
          },
          "fs/readFile": { dataBase64: btoa("file bytes") },
        };
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
          data: { channel: "work://message", payload: { id: request.id, result: answers[request.method!] ?? {} } },
        })));
        return undefined;
      },
    } as unknown as typeof window.electronBridge;
  }

  beforeEach(() => {
    localStorage.clear();
    window.location.hash = "";
    airgap = "off";
    ephemeral = false;
    levelAsks = 0;
    vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
    host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
    installBridge();
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
    delete window.electronBridge;
    window.location.hash = "";
    vi.unstubAllGlobals();
  });

  const found = async <T extends Element>(find: () => T | null | undefined) => vi.waitFor(() => {
    const each = find();
    expect(each).toBeTruthy();
    return each!;
  });
  const click = (element: Element) => act(async () => (element as HTMLElement).click());
  const settle = () => act(async () => new Promise((done) => setTimeout(done, 30)));
  const named = (selector: string, words: string) => () => [...host.querySelectorAll(selector)].find((each) => each.textContent?.includes(words));

  /** Opens a file of the question through "Files from answers"; its tab is in front when this returns. */
  async function open(file: string): Promise<void> {
    await click(await found(() => host.querySelector('.rail-more button[aria-haspopup="menu"]')));
    await click(await found(named('.rail-menu [role="menuitem"]', "Files from answers")));
    await click(await found(named(".ask-file", file)));
    await found(named('[role="tab"][aria-selected="true"]', file));
    await found(file === "chart.png" ? () => host.querySelector(".artifact-view") : named(".file-tools button", "Mention"));
    await settle();
  }

  const links = () => [...host.querySelectorAll<HTMLAnchorElement>("a[download]")].map((link) => link.getAttribute("href"));

  it.each([["a text file", "notes.txt"], ["a rendered one", "chart.png"]])("saves %s", async (_kind, file) => {
    await act(async () => root.render(<App />));
    await open(file);
    await vi.waitFor(() => expect(links()).toEqual([href(file)]));
  });

  it.each(["notes.txt", "chart.png"])("offers nothing for an incognito question (%s)", async (file) => {
    ephemeral = true;
    await act(async () => root.render(<App />));
    await open(file);
    await found(() => host.querySelector("main.thread-pane.incognito"));
    expect(links()).toEqual([]);
  });

  it.each(["notes.txt", "chart.png"])("offers nothing with the air gap on (%s)", async (file) => {
    airgap = "on";
    await act(async () => root.render(<App />));
    await open(file);
    expect(levelAsks).toBeGreaterThan(0);
    await vi.waitFor(() => expect(links()).toEqual([]));
  });
});
