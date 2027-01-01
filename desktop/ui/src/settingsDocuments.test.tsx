// @vitest-environment happy-dom
// Settings › Your documents and the test notification, pressed on the Settings page. The page's own bridge sends
// what it sends in the app; the main process is stood in for by a small index its own messages change.
import { readFileSync } from "node:fs";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DEFAULT_PREFS } from "./prefs";
import { SettingsDialog, type SettingsPage, type SettingsProps } from "./SettingsDialog";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Message = { type: string; [key: string]: unknown };
const NOW = Date.parse("2026-06-01T12:00:00Z");
const NONE = { documents: 0, indexed: 0, pending: 0, failed: 0, duplicates: 0, skipped: 0, chunks: 0, embedded: 0, needs_ocr_pages: 0, needs_ocr_documents: 0 };
const collection = (name: string, root: string, more: object = {}) =>
  ({ name, root, enabled: true, default: false, counts: { ...NONE }, last_status: null as string | null, last_run: null as number | null, disk_bytes: 0, ...more });

let host: HTMLDivElement;
let root: Root;
let index: ReturnType<typeof collection>[];
let missing: string | null;
/** What the page asked of the main process beyond reading the index, in order. */
let sent: Message[];
let reads: number;
/** The folder the system's chooser gives back; null when it is closed. */
let picked: string | null;
/** A failure the main process answers the next message of this type with. */
let failure: { type: string; message: string } | null;
let asked: string[];
let yes: boolean;
let notice: ReturnType<typeof vi.fn>;

const rows = () => [...host.querySelectorAll(".settings-list.documents li")];
const names = () => rows().map((row) => row.querySelector("strong")!.textContent);
const button = (within: ParentNode, name: string) => {
  const found = [...within.querySelectorAll("button")].filter((each) => each.textContent === name);
  expect(found, `button ${name}`).toHaveLength(1);
  return found[0];
};
const press = (within: ParentNode, name: string) => act(async () => button(within, name).click());
const field = () => host.querySelector<HTMLInputElement>('input[aria-label="Folder to add"]')!;
const type = (text: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field(), text);
  field().dispatchEvent(new Event("input", { bubbles: true }));
});

async function show(page: SettingsPage = "documents"): Promise<void> {
  const props = {
    page, setPage: vi.fn(), prefs: DEFAULT_PREFS, onChange: vi.fn(), onClose: vi.fn(), notice,
    worktrees: { root: null, autoCleanup: true, keep: 15, acrossRepos: false }, onWorktree: vi.fn(), projectFolders: [],
    listArchived: async () => [], unarchive: async () => {}, removedProjects: [], readConfig: async () => ({}), writeConfig: async () => {},
    memoryStatus: async () => ({ v2ConsolidatedThreads: 0, v2Ready: false }), resetMemories: async () => {},
  } as unknown as SettingsProps;
  await act(async () => root.render(<SettingsDialog {...props} />));
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"], now: NOW });
  index = [
    collection("contracts", "/home/owner/contracts", {
      counts: { ...NONE, documents: 9, indexed: 5, pending: 2, failed: 1, chunks: 40, embedded: 30, needs_ocr_pages: 3 },
      last_status: "partial", last_run: NOW / 1000 - 25 * 60, disk_bytes: 3 * 1024 * 1024,
    }),
    collection("Documents", "/home/owner/Documents", { enabled: false, default: true, counts: { ...NONE, documents: 7, indexed: 7, chunks: 12, embedded: 12 }, last_status: "ok", disk_bytes: 2048 }),
  ];
  missing = null;
  sent = [];
  reads = 0;
  picked = null;
  failure = null;
  asked = [];
  yes = true;
  notice = vi.fn();
  vi.stubGlobal("confirm", (question: string) => { asked.push(question); return yes; });
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (raw: unknown) => {
      const message = raw as Message;
      if (message.type === "docs/status") reads++;
      else sent.push(message);
      if (failure?.type === message.type) throw new Error(failure.message);
      switch (message.type) {
        case "docs/status": return { collections: structuredClone(index), runtime_missing: missing };
        case "docs/add": index.push(collection(String(message.folder).split("/").pop()!, String(message.folder))); return null;
        case "docs/remove": index = index.filter((each) => each.name !== message.name); return null;
        case "dialog/open-folder": return picked;
        default: return null;
      }
    },
  } as unknown as typeof window.electronBridge;
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("the folders of Your documents (#3594)", () => {
  it("says that a folder which was moved away cannot be read (bug #7167, D14)", async () => {
    // The status a run leaves once the folder is gone (ragon-docs-rs/src/index.rs).
    const receipt = process.env.RAGON_DOCS_MOVED_STATUS;
    if (receipt) {
      const status = JSON.parse(readFileSync(receipt, "utf8")) as { collections: typeof index };
      index = status.collections;
    } else {
      index = [collection("contracts", "/home/owner/contracts", { last_status: "failed: /home/owner/contracts is not accessible", last_run: NOW / 1000 })];
    }
    const [gone] = index;
    expect(gone.last_status).toContain(`failed: ${gone.root} is not `);
    await show();
    expect(rows()[0].textContent).toContain(gone.last_status);
  });

  it("shows each folder with its counts, what failed, the last run and the disk it takes", async () => {
    await show();
    expect(rows().map((row) => [...row.children].slice(0, 2).map((line) => line.textContent))).toEqual([
      ["contracts /home/owner/contracts", "5 documents · 40 passages (10 not yet searchable by meaning) · 2 waiting · 1 could not be read · 3 scanned pages without text · last indexed 25 min ago (partial) · 3.0 MB"],
      ["Documents /home/owner/Documents (off)", "7 documents · 12 passages · last indexed never · 2 KB"],
    ]);
  });

  it("reads the index again while the page is open, and no more once it is closed", async () => {
    await show();
    index[0].counts.indexed = 6;
    await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
    expect(rows()[0].textContent).toContain("6 documents");
    act(() => root.render(null));
    const before = reads;
    await vi.advanceTimersByTimeAsync(30_000);
    expect(reads).toBe(before);
  });

  it("says when there is no folder, when indexing waits, and when the index cannot be read", async () => {
    index = [];
    missing = "the model is not here yet";
    await show();
    expect(names()).toEqual([]);
    expect(host.textContent).toContain("No folders yet.");
    expect(host.textContent).toContain("Indexing waits: the model is not here yet.");
    failure = { type: "docs/status", message: "ragon docs did not answer" };
    await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
    expect(host.textContent).toContain("ragon docs did not answer");
  });
});

describe("adding a folder to Your documents (#3598)", () => {
  it("adds the path typed, without the spaces around it, and shows it", async () => {
    await show();
    expect(button(host, "Add").disabled).toBe(true);
    await type("  /srv/papers ");
    await press(host, "Add");
    expect(sent).toEqual([{ type: "docs/add", folder: "/srv/papers" }]);
    expect(names()).toEqual(["contracts", "Documents", "papers"]);
    expect(field().value).toBe("");
  });

  it("adds it with Enter too, and nothing for an empty field", async () => {
    await show();
    const enter = () => act(async () => { field().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
    await enter();
    expect(sent).toEqual([]);
    await type("/srv/papers");
    await enter();
    expect(sent).toEqual([{ type: "docs/add", folder: "/srv/papers" }]);
  });

  it("adds the folder picked in the system's chooser, and nothing when it is closed", async () => {
    await show();
    await press(host, "Choose…");
    expect(sent).toEqual([{ type: "dialog/open-folder" }]);
    picked = "/srv/letters";
    await press(host, "Choose…");
    expect(sent.slice(1)).toEqual([{ type: "dialog/open-folder" }, { type: "docs/add", folder: "/srv/letters" }]);
    expect(names()).toContain("letters");
  });

  it("says why a folder was refused, and keeps what was typed", async () => {
    failure = { type: "docs/add", message: "not a folder" };
    await show();
    await type("/srv/nowhere");
    await press(host, "Add");
    expect((notice.mock.calls[0][0] as Error).message).toBe("not a folder");
    expect(field().value).toBe("/srv/nowhere");
    expect(button(host, "Add").disabled).toBe(false);
  });
});

describe("a folder's own buttons in Your documents", () => {
  it("rebuilds the index of that folder (#3601)", async () => {
    await show();
    const before = reads;
    await press(rows()[1], "Rebuild");
    expect(sent).toEqual([{ type: "docs/reindex", name: "Documents" }]);
    expect(reads).toBe(before + 1);
    expect(asked).toEqual([]);
  });

  it("removes the index of that folder only after a yes (#3604)", async () => {
    await show();
    yes = false;
    await press(rows()[0], "Remove");
    expect(asked).toEqual(["Stop searching /home/owner/contracts? Its index (the documents' text) is deleted; the files are not touched."]);
    expect(sent).toEqual([]);
    expect(names()).toEqual(["contracts", "Documents"]);
    yes = true;
    await press(rows()[0], "Remove");
    expect(sent).toEqual([{ type: "docs/remove", name: "contracts" }]);
    expect(names()).toEqual(["Documents"]);
  });

  it("asks in other words for the folder that is there from the start (#3604)", async () => {
    await show();
    yes = false;
    await press(rows()[1], "Remove");
    expect(asked).toEqual(["Stop searching /home/owner/Documents? Its index (the documents' text) is deleted; the files are not touched. It is a default folder: it will not be added back."]);
  });
});

describe("Settings › Notifications (#3178)", () => {
  it("has the main process show the test notification at a press, not before", async () => {
    await show("notifications");
    const tests = () => sent.filter((message) => message.type === "notify/test");
    expect(tests()).toEqual([]);
    await press(host, "Send a test notification");
    expect(tests()).toEqual([{ type: "notify/test" }]);
  });
});
