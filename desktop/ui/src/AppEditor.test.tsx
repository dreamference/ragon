// @vitest-environment happy-dom
// The window in the editor's panel (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §3.3): Work alone, without the
// places the editor has no page for, and with the air-gap command going to the extension host.
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
// Imported at the top, not inside a hook: Vitest reads a test file's imports before its hooks start, with
// no time limit on that, while a hook has 10 s. `./App` brings its whole static graph with it (about 300
// modules, 4.4 MB of source, among them highlight.js, marked and xterm), and the first read of it on a cold
// disk is a read of every one of those files from the disk.
import { App } from "./App";

// Set before App.tsx is read: it asks for its host once (`HOST`, and `IN_EDITOR` from it). `vi.hoisted` runs
// ahead of every import above, whatever their order here, so App.tsx already sees it.
vi.hoisted(() => {
  window.ragonWindowType = "ide";
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Message = { type: string; level?: string; text?: string; enabled?: boolean; message?: { id?: number; method?: string; params?: unknown } };
const exampleThread = { id: "editor-thread", name: null, preview: "", cwd: "/work/project", turns: [], ephemeral: false, status: { type: "idle" } };
let contextFixture = false;

const messages: Message[] = [];
// The extension host's own two calls, for the case that runs them against a stand-in `ragon`. They are taken
// with `import.meta.glob`, whose path TypeScript does not follow: an `import` would have it check
// `desktop/electron` with the UI, which is built before that folder's packages are installed.
type HostCalls = {
  airgapped: (ragon: string, thread: string | null) => Promise<{ level: string; source: string }>;
  setDefault: (ragon: string, level: "off" | "on") => Promise<string>;
};
const hostModule = import.meta.glob<HostCalls>("../../electron/src/airgapped.ts");
let hostCalls: HostCalls;

/** A stand-in `ragon` program the air-gap messages are answered with, in place of the fixed answers. */
let program: string | null = null;
let host: HTMLDivElement;
let root: Root;

beforeEach(async () => {
  let level = "off";
  // The once-only read of the host happened under `vi.hoisted` above; `bridge.host()` is asked again while
  // the app runs, and afterEach takes the type away, so every test puts it back before rendering.
  window.ragonWindowType = "ide";
  window.electronBridge = {
    sendMessageFromView: async (message: Message) => {
      messages.push(message);
      if (contextFixture && message.type === "work/editor-context") {
        if (message.text === undefined) return { activeFile: "example.txt", selectionLines: 1, selectionRanges: 1, openTabs: 0, diagnostics: 0 };
        return { text: message.enabled ? `# Context from my IDE setup:\n\n## Active selection of the file:\ninclude\n\n## My request for Codex:\n${message.text}` : message.text, file: null };
      }
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (program && message.type === "work/airgapped") return hostCalls.airgapped(program, null);
      if (program && message.type === "work/airgapped-default") return hostCalls.setDefault(program, message.level as "off" | "on");
      if (message.type === "work/start") return { served_model: "test-model", started: true };
      if (message.type === "work/target") return { cwd: "/work/project", thread: null };
      if (message.type === "work/airgapped") return { level, source: "the test" };
      if (message.type === "work/airgapped-default") return `Default level: ${(level = message.level!)}`;
      if (message.type === "prefs/read") return {};
      if (message.type === "work/send" && message.message?.method && message.message.id !== undefined) {
        const list = /\/(?:list|readDirectory)$/.test(message.message.method);
        const result = contextFixture && message.message.method === "thread/start" ? { thread: exampleThread }
          : contextFixture && message.message.method === "turn/start" ? { turn: { id: "test-turn", items: [], status: "completed", error: null } }
          : list ? { data: [], entries: [], nextCursor: null } : { config: {}, requirements: null };
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
          data: { channel: "work://message", payload: { id: message.message!.id, result } },
        })));
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(host.querySelector<HTMLTextAreaElement>(".composer textarea")?.disabled).toBe(false));
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  program = null;
  contextFixture = false;
});

async function type(text: string): Promise<HTMLTextAreaElement> {
  const composer = host.querySelector<HTMLTextAreaElement>(".composer textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(composer, text);
    composer.dispatchEvent(new Event("input", { bubbles: true }));
  });
  return composer;
}

async function submit(text: string): Promise<void> {
  await type(text);
  await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
}

async function enter(text: string): Promise<void> {
  const composer = await type(text);
  await act(async () => {
    composer.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  });
}

it("shows Work in the opened folder, and none of the app's other places", async () => {
  await vi.waitFor(() => expect(host.textContent).toContain("/work/project"));
  expect(host.querySelector(".work.view-work")).not.toBeNull();
  for (const place of [".rail", ".avatar-button", ".views", ".settings-nav"]) expect(host.querySelector(place), place).toBeNull();
  await submit("/mcp");
  await vi.waitFor(() => expect(host.textContent).toContain("That page is in the Ragon app."));
});

it("ide_folderless_send_keeps_work_and_draft", async () => {
  act(() => root.unmount());
  root = createRoot(host);
  const bridge = window.electronBridge!;
  const send = bridge.sendMessageFromView;
  bridge.sendMessageFromView = async (message) => {
    if ((message as Message).type === "work/target") return { cwd: null, thread: null };
    return send(message);
  };

  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(host.querySelector<HTMLTextAreaElement>(".composer textarea")?.disabled).toBe(false));
  const before = messages.length;
  await submit("Keep this Work draft");

  expect(host.querySelector(".work.view-work")).not.toBeNull();
  expect(host.textContent).toContain("Name the project folder for the new chat.");
  expect(host.querySelector<HTMLTextAreaElement>(".composer textarea")?.value).toBe("Keep this Work draft");
  expect(messages.slice(before).filter(({ message }) => /^(thread|turn)\/start$/.test(message?.method ?? ""))).toEqual([]);
});

it("sends the air-gap command to the extension host and shows the level it answers", async () => {
  await submit("/airgapped default on");
  await vi.waitFor(() => expect(messages).toContainEqual({ type: "work/airgapped-default", level: "on" }));
  await submit("/airgapped");
  await vi.waitFor(() => expect(host.querySelector('.info-panel[aria-label="Airgapped"] p strong')?.textContent).toBe("on"));
});

it("turns the default back off, and a word it does not know changes nothing and says how", async () => {
  await submit("/airgapped default on");
  await vi.waitFor(() => expect(messages).toContainEqual({ type: "work/airgapped-default", level: "on" }));
  await submit("/airgapped default off");
  await vi.waitFor(() => expect(messages).toContainEqual({ type: "work/airgapped-default", level: "off" }));
  await vi.waitFor(() => expect(host.querySelector('.info-panel[aria-label="Airgapped"] pre')?.textContent).toBe("Default level: off"));
  const writes = messages.filter((message) => message.type === "work/airgapped-default").length;
  await submit("/airgapped default sideways");
  await vi.waitFor(() => expect(host.querySelector('.info-panel[aria-label="Airgapped"] p')?.textContent).toContain("set it with /airgapped default on"));
  expect(messages.filter((message) => message.type === "work/airgapped-default")).toHaveLength(writes);
  await submit("/airgapped");
  await vi.waitFor(() => expect(host.querySelector('.info-panel[aria-label="Airgapped"] p strong')?.textContent).toBe("off"));
  expect(host.querySelector('.info-panel[aria-label="Airgapped"] p')?.textContent).toBe("Airgapped is off (the test).");
});

// Enter to effect: the typed command goes through the window and the extension host's own calls to a
// program outside this code, which keeps the level in a file. The program is a shell script.
it.skipIf(process.platform === "win32")("saves the default in the ragon program's file when the command is entered with Enter", async () => {
  const folder = mkdtempSync(join(tmpdir(), "ragon-airgapped-enter-"));
  try {
    hostCalls = await hostModule["../../electron/src/airgapped.ts"]!();
    const saved = join(folder, "level");
    writeFileSync(saved, "off\n");
    program = join(folder, "ragon");
    writeFileSync(program, `#!/bin/sh
case "$1 $2" in
  "airgapped default") [ "$3" != on ] || sleep 2; echo "$3" > '${saved}'; echo "Airgapped: $3 for new sessions" ;;
  "airgapped --json") printf '{"level":"%s","source":"the stand-in file"}' "$(cat '${saved}')" ;;
  *) exit 2 ;;
esac
`, { mode: 0o755 });
    const panel = () => host.querySelector('.info-panel[aria-label="Airgapped"]')?.textContent;
    await enter("/airgapped default on");
    // The first stand-in process can take longer to launch on macOS.
    await vi.waitFor(() => expect(panel()).toContain("Airgapped: on for new sessions"), { timeout: 5_000 });
    expect(readFileSync(saved, "utf8")).toBe("on\n");
    await enter("/airgapped");
    await vi.waitFor(() => expect(panel()).toContain("the stand-in file"));
    expect(host.querySelector('.info-panel[aria-label="Airgapped"] p strong')?.textContent).toBe("on");
    await enter("/airgapped default off");
    await vi.waitFor(() => expect(panel()).toContain("Airgapped: off for new sessions"));
    expect(readFileSync(saved, "utf8")).toBe("off\n");
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});


it("the editor composer includes the visible context until it is turned off", async () => {
  contextFixture = true;
  await act(async () => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://editor-context" } })));
  const chip = () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Editor context"]');
  await vi.waitFor(() => expect(chip()?.textContent).toContain("example.txt"));
  const turns = () => messages.filter((sent) => sent.message?.method === "turn/start" || sent.message?.method === "turn/steer");
  const count = turns().length;
  await submit("Describe it");
  await vi.waitFor(() => expect(turns()[count]?.message?.params).toMatchObject({
    input: [{ type: "text", text: expect.stringContaining("include"), text_elements: [] }],
  }));
  await act(async () => chip()!.click());
  await submit("Plain request");
  await vi.waitFor(() => expect(turns()[count + 1]?.message?.params).toMatchObject({
    input: [{ type: "text", text: "Plain request", text_elements: [] }],
  }));
});

it("the path menu opens a file at a Windows drive root in that root (bug #5892)", async () => {
  expect(await openedFromPathMenu(["C:\\notes.md", "D:/notes.md"])).toEqual([["C:\\", "notes.md"], ["D:/", "notes.md"]]);
});

it("the path menu opens any other file in its folder (bug #5892)", async () => {
  expect(await openedFromPathMenu(["C:\\docs\\notes.md", "/work/project/notes.md", "/notes.md"]))
    .toEqual([["C:\\docs", "notes.md"], ["/work/project", "notes.md"], ["/", "notes.md"]]);
});

it.fails("bug #5866: edit-card Undo and Rewind thread are separate in an IDE webview", async () => {
  contextFixture = true;
  await submit("Change the file");
  const threadId = exampleThread.id;
  const turnId = "test-turn";
  const item = {
    id: "patch", type: "fileChange", status: "completed",
    changes: [{ path: "edit.txt", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-before\n+after\n" }],
  };
  const emit = (method: string, params: object) => window.dispatchEvent(new MessageEvent("message", {
    data: { channel: "work://message", payload: { method, params } },
  }));
  await act(async () => {
    emit("turn/started", { threadId, turn: { id: turnId } });
    emit("item/completed", { threadId, turnId, item });
    emit("turn/diff/updated", { threadId, turnId, diff: "diff --git a/edit.txt b/edit.txt\n" + item.changes[0].diff });
    emit("turn/completed", { threadId, turn: { id: turnId, status: "completed", items: [item] } });
  });
  const button = (label: string, scope: ParentNode = host) =>
    [...scope.querySelectorAll("button")].find((entry) => entry.textContent?.trim() === label)!;
  const rewinds = () => messages.filter(({ message }) => message?.method === "thread/revert");
  const blocked = vi.fn(() => false);
  vi.stubGlobal("confirm", blocked);
  try {
    await act(async () => button("Undo").click());
    expect(messages).toContainEqual({ type: "work/undo-files", threadId, turnId });
    expect(rewinds()).toEqual([]);
    expect(host.textContent).toContain("edit.txt");

    await act(async () => button("Rewind thread").click());
    const dialog = () => host.querySelector<HTMLDialogElement>('dialog[aria-label="Rewind thread"]')!;
    await act(async () => button("Cancel", dialog()).click());
    expect(rewinds()).toEqual([]);
    await act(async () => button("Rewind thread").click());
    await act(async () => button("Rewind thread", dialog()).click());
    expect(rewinds()).toHaveLength(1);
    expect(rewinds()[0].message?.params).toEqual({ threadId, beforeTurnId: turnId });
    expect(messages.filter(({ type }) => type === "work/undo-files")).toHaveLength(1);
    expect(blocked).not.toHaveBeenCalled();
  } finally {
    vi.unstubAllGlobals();
  }
});

/** A turn that changed `files`, then for each a right-click on its path and "Open in the editor": the folder and name asked for. */
async function openedFromPathMenu(files: string[]): Promise<unknown[]> {
  contextFixture = true;
  const before = messages.length;
  const sent = () => messages.slice(before);
  await submit("Change them");
  await vi.waitFor(() => expect(sent().some(({ message }) => message?.method === "turn/start")).toBe(true));
  await act(async () => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: {
    method: "item/started",
    params: { threadId: exampleThread.id, turnId: "test-turn", startedAtMs: 0, item: {
      id: "change", type: "fileChange", status: "completed", changes: files.map((path) => ({ path, kind: { type: "add" }, diff: "one\n" })),
    } },
  } } })));
  for (const file of files) {
    const named = [...host.querySelectorAll<HTMLElement>("[data-path]")].find((element) => element.dataset.path === file);
    await act(async () => void named!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true })));
    const open = [...host.querySelectorAll<HTMLButtonElement>(".path-menu button")].find((button) => button.textContent === "Open in the editor");
    await act(async () => open!.click());
  }
  return sent().filter(({ type }) => type === "editor/open").map((message) => {
    const { root: folder, path } = message as unknown as { root: string; path: string };
    return [folder, path];
  });
}
