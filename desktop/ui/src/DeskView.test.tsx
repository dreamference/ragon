// @vitest-environment happy-dom
// The plain Work view's controls, used as its user uses them (specs/DREAMFERENCE_RAGON_DESK_WORK.md §6.1,
// §6.2): a subfolder opened and closed from its row, a file chosen from its row and shown in the preview,
// "Show in folder" naming the file the preview shows, Steps' "Show details", and the "New task in a
// folder" dialog's Close. desk.test.ts reads the same parts as markup under Node; a click needs a page.
import { act, useState, type ComponentProps, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DeskWorkspace, DeskWorkspaceContent, TaskFolderDialog } from "./DeskView";
import type { DeskUndoRecord } from "./bridge";
import type { DeskSnapshot } from "./desk";
import type { FsReadDirectoryEntry } from "./protocol/v2/FsReadDirectoryEntry";
import type { ThreadItem } from "./protocol/v2/ThreadItem";
import type { RpcClient } from "./rpc";
import { ScriptedServer } from "./scripted-server";
import type { TurnView } from "./store";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const root = "/work/documents";
const file = (fileName: string): FsReadDirectoryEntry => ({ fileName, isFile: true, isDirectory: false });
const folder = (fileName: string): FsReadDirectoryEntry => ({ fileName, isFile: false, isDirectory: true });
const command = (id: string, text: string): Extract<ThreadItem, { type: "commandExecution" }> => ({
  type: "commandExecution", id, command: text, cwd: root, source: "agent",
  status: "completed", commandActions: [], exitCode: 0, aggregatedOutput: null,
  pluginId: null, scriptPath: null, processId: null, durationMs: null,
});
/** A finished turn whose one command wrote `name` in the task folder. */
const wrote = (id: string, name: string): TurnView => ({
  id, status: "completed", items: [command(id, `python3 -c 'doc.save("${name}")'`)], error: null, diff: null,
});

/** `ragon app-server` for the workspace: each folder's entries come from `listing`; a file's text is what `texts` holds under its name. */
const serverFor = (listing: (path: unknown) => FsReadDirectoryEntry[], texts: Record<string, string> = {}) => new ScriptedServer({
  "fs/readDirectory": ({ path }) => ({ entries: listing(path) }),
  "fs/watch": () => ({}),
  "fs/unwatch": () => ({}),
  "fs/readFile": ({ path }) => ({ dataBase64: btoa(texts[String(path).split("/").pop() ?? ""] ?? "") }),
});

type Sent = { type: string; path?: string; dir?: string; target?: string };

/** The app's main process behind `window.electronBridge` (desktop/electron/src/preload.ts), a recording stand-in: what the page sent it. */
function mainProcess(): Sent[] {
  const sent: Sent[] = [];
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: Sent) => {
      sent.push(message);
      return message.type === "file/size" ? null : message.type === "file/editable" ? false : null;
    },
  } as unknown as typeof window.electronBridge;
  return sent;
}

/** The workspace under the app's own switch for the details (App.tsx `onToggleDetails`): the Steps header's button alone says whether they show. */
function WithDetails(props: Omit<ComponentProps<typeof DeskWorkspaceContent>, "detailsOpen" | "onToggleDetails">) {
  const [detailsOpen, setDetailsOpen] = useState(false);
  return <DeskWorkspaceContent {...props} detailsOpen={detailsOpen} onToggleDetails={() => setDetailsOpen((open) => !open)} />;
}

/** The "New task in a folder" dialog as the app shows it (App.tsx): on screen until it says it was closed. */
function NewTaskDialog(props: { client: RpcClient; onPick: (folder: string) => void; onClose: () => void }) {
  const [open, setOpen] = useState(true);
  return open ? <TaskFolderDialog client={props.client} notice={() => {}} onAsk={() => ({ resolve: () => true, fail: () => true })} onPick={props.onPick} onClose={() => { props.onClose(); setOpen(false); }} /> : null;
}

let host: HTMLDivElement;
let dom: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  dom = createRoot(host);
});

afterEach(() => {
  act(() => dom.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
});

const show = (element: ReactElement) => act(async () => dom.render(element));
const click = (element: Element | null) => act(async () => { (element as HTMLElement).click(); });
const buttonNamed = (selector: string, text: string) =>
  [...host.querySelectorAll<HTMLElement>(selector)].find((entry) => entry.textContent?.trim() === text) ?? null;
/** The plain workspace as the app mounts it (App.tsx) over a server's folder, with nothing else on. */
const mount = (server: ScriptedServer, turns: TurnView[] = []) => show(<DeskWorkspace root={root} turns={turns} turnDiff={null}
  client={server.client} listen={server.listen} editor={null} detailsOpen={false} onToggleDetails={() => {}}
  onMention={() => {}} notice={() => {}} />);

describe("the plain Work view's Files pane", () => {
  it("opens a subfolder from its row, which reads it from the server, and closes it again (#3492)", async () => {
    const subfolder = root + "/exports";
    const server = serverFor((path) => path === root ? [file("budget.csv"), folder("exports")] : [file("report.txt")]);
    const row = () => host.querySelector<HTMLButtonElement>(`.desk-files button[title='${subfolder}']`);
    const expanded = () => host.querySelector("[role=treeitem][aria-label=exports]")?.getAttribute("aria-expanded");
    const child = () => host.querySelector(`[data-path='${subfolder}/report.txt']`);
    const reads = () => server.sent.filter((message) => message.method === "fs/readDirectory").map((message) => message.params?.path);

    await mount(server);
    await vi.waitFor(() => expect(row()).not.toBeNull());
    expect(expanded()).toBe("false");
    expect(child()).toBeNull();
    expect(reads()).toEqual([root]);

    await click(row());
    expect(expanded()).toBe("true");
    await vi.waitFor(() => expect(child()).not.toBeNull());
    expect(reads()).toEqual([root, subfolder]);
    expect(server.sent).toContainEqual({ method: "fs/watch", params: { watchId: expect.any(String), path: subfolder } });

    await click(row());
    expect(expanded()).toBe("false");
    expect(child()).toBeNull();
    expect(reads()).toEqual([root, subfolder]);
  });

  it.fails("bug #5810: indents nested Desk files at inline start", async () => {
    host.dir = "rtl";
    const subfolder = root + "/exports";
    await mount(serverFor((path) => path === root ? [folder("exports")] : [file("report.txt")]));
    await vi.waitFor(() => expect(host.querySelector(`.desk-files button[title='${subfolder}']`)).not.toBeNull());
    await click(host.querySelector(`.desk-files button[title='${subfolder}']`));
    const child = () => host.querySelector<HTMLElement>(`[data-path='${subfolder}/report.txt']`);
    await vi.waitFor(() => expect(child()).not.toBeNull());
    expect(child()!.style.paddingInlineStart).toBe("32px");
  });

  it("shows in the preview the file chosen from its row, then the next one chosen (#3495)", async () => {
    const server = serverFor(() => [file("budget.csv"), file("notes.txt")], { "notes.txt": "Quarter totals\n", "budget.csv": "item,cost\n10,20\n" });
    const row = (name: string) => host.querySelector(`[data-path='${root}/${name}']`);
    const chosen = () => host.querySelector("[role=treeitem][aria-selected=true]")?.getAttribute("aria-label");
    const shown = () => host.querySelector(".desk-preview-name")?.textContent;
    const readFile = (name: string) => ({ method: "fs/readFile", params: { path: `${root}/${name}` } });

    await mount(server);
    await vi.waitFor(() => expect(row("notes.txt")).not.toBeNull());
    expect(chosen()).toBeUndefined();
    expect(shown()).toBeUndefined();
    expect(host.querySelector(".desk-preview-body")!.textContent).toBe("Files Ragon makes or changes show here.");

    await click(row("notes.txt"));
    expect(chosen()).toBe("notes.txt");
    expect(host.querySelector(".desk-file-row.selected")!.getAttribute("data-path")).toBe(`${root}/notes.txt`);
    expect(shown()).toBe("notes.txt");
    expect(host.querySelector(".desk-preview .desk-head strong")!.textContent).toBe("Preview");
    expect(server.sent).toContainEqual(readFile("notes.txt"));
    await vi.waitFor(() => expect(host.querySelector(".desk-preview-body .file-view code")?.textContent).toContain("Quarter totals"));

    await click(row("budget.csv"));
    expect(chosen()).toBe("budget.csv");
    expect(shown()).toBe("budget.csv");
    expect(server.sent).toContainEqual(readFile("budget.csv"));
    await vi.waitFor(() => expect([...host.querySelectorAll(".desk-preview-body .table-artifact th")].map((cell) => cell.textContent)).toEqual(["item", "cost"]));
  });
});

describe("the plain Work view's preview header", () => {
  it("has Show in folder ask the app for the file the preview shows (#3580)", async () => {
    const sent = mainProcess();
    const server = serverFor(() => [file("budget.csv"), file("report.txt")], { "report.txt": "Report\n" });
    const reveals = () => sent.filter((message) => message.type === "open/reveal");
    const showInFolder = () => buttonNamed(".desk-preview .desk-head button", "Show in folder");

    await mount(server, [wrote("write", "report.txt")]);
    await vi.waitFor(() => expect(host.querySelector(".desk-preview-name")?.textContent).toBe("report.txt"));
    expect(host.querySelector(".desk-preview .desk-head strong")!.textContent).toBe("What Ragon made");
    expect(reveals()).toEqual([]);

    await click(showInFolder());
    expect(reveals()).toEqual([{ type: "open/reveal", path: `${root}/report.txt` }]);

    // It is the file shown, not one fixed when the preview opened: choose another, and the app is asked for it.
    await click(host.querySelector(`[data-path='${root}/budget.csv']`));
    expect(host.querySelector(".desk-preview-name")?.textContent).toBe("budget.csv");
    await click(showInFolder());
    expect(reveals()).toEqual([{ type: "open/reveal", path: `${root}/report.txt` }, { type: "open/reveal", path: `${root}/budget.csv` }]);
  });
});

describe("the plain Work view's Steps pane", () => {
  it("shows what the steps did while Show details is on, and hides it again (#3489)", async () => {
    const snapshot: DeskSnapshot = {
      listings: {}, marks: new Map(), files: [], producedFile: null, selectedFile: null, checkPages: [],
      steps: [
        { id: "plan-turn-0", text: "Draft the report", status: "completed", detail: null },
        { id: "write", text: "Wrote report.txt", status: "completed", detail: { command: "python3 make_report.py", output: "Wrote 4 pages", exitCode: 0 } },
        { id: "edit", text: "Wrote notes.txt", status: "completed", detail: { diff: "@@ -1 +1 @@\n-a\n+b" } },
        { id: "check", text: "Command failed", status: "failed", detail: { command: "ragon desk check report.txt", output: "could not open", exitCode: 2 } },
      ],
    };
    const server = new ScriptedServer({});
    await show(<WithDetails root={root} snapshot={snapshot} client={server.client} listen={server.listen} editor={null}
      turnDiff={"@@ -1 +1 @@\n-old\n+new"} openDirs={new Set<string>()} selectFile={() => {}} toggleSubfolder={() => {}}
      refresh={() => {}} notice={() => {}} onMention={() => {}} onOpenTerminal={vi.fn()} />);

    const toggle = () => host.querySelector<HTMLButtonElement>(".desk-steps .desk-details-toggle")!;
    expect(toggle().textContent).toBe("Show details");
    expect(toggle().getAttribute("aria-expanded")).toBe("false");
    expect(host.querySelector(".desk-step-list")!.textContent).toContain("Draft the report");
    expect(host.querySelector(".desk-steps")!.textContent).toContain("3 of 4 done");
    expect(host.querySelector(".desk-step-detail")).toBeNull();
    expect(host.querySelector(".desk-turn-diff")).toBeNull();
    expect(host.querySelector(".desk-terminal-action")).toBeNull();

    await click(toggle());
    expect(toggle().textContent).toBe("Hide details");
    expect(toggle().getAttribute("aria-expanded")).toBe("true");
    expect(host.querySelector(".desk-step-list")!.textContent).toContain("Draft the report");
    expect([...host.querySelectorAll(".desk-detail-cmd code")].map((code) => code.textContent)).toEqual(["python3 make_report.py", "ragon desk check report.txt"]);
    expect([...host.querySelectorAll(".desk-detail-output")].map((output) => output.textContent)).toEqual(["Wrote 4 pages", "could not open"]);
    expect(host.querySelector(".desk-detail-cmd .exit")!.textContent).toBe(" exit 2");
    expect(host.querySelector(".desk-step-detail .desk-detail-diff")!.textContent).toBe("@@ -1 +1 @@\n-a\n+b");
    expect(host.querySelector(".desk-turn-diff pre")!.textContent).toBe("@@ -1 +1 @@\n-old\n+new");
    expect(host.querySelector(".desk-terminal-action button")!.textContent).toContain("Open terminal");

    await click(toggle());
    expect(toggle().textContent).toBe("Show details");
    expect(host.querySelector(".desk-step-detail")).toBeNull();
    expect(host.querySelector(".desk-turn-diff")).toBeNull();
    expect(host.querySelector(".desk-terminal-action")).toBeNull();
  });
});

describe("the New task in a folder dialog", () => {
  it("closes from its Close button, choosing no folder (#3583)", async () => {
    const server = new ScriptedServer({});
    const onPick = vi.fn<(folder: string) => void>();
    const onClose = vi.fn<() => void>();
    const dialog = () => host.querySelector("[role=dialog][aria-label='New task in a folder']");

    await show(<NewTaskDialog client={server.client} onPick={onPick} onClose={onClose} />);
    expect(dialog()!.textContent).toContain("Use ~/Documents/Ragon/");
    await click(dialog()!.querySelector("button[aria-label=Close]"));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(dialog()).toBeNull();
    expect(onPick).not.toHaveBeenCalled();
    expect(server.sent).toEqual([]);
  });
});

describe("the plain Work view's Undo buttons", () => {
  /**
   * The workspace with its Undo buttons on the app's own bridge (`bridge.deskUndo`). The main process is a
   * stand-in with a list of snapshots: it notes what was asked, and holds an undo until `finish` is called.
   */
  async function mountUndo(records: DeskUndoRecord[]) {
    const asked: Sent[] = [];
    let kept = records;
    let finish: (after: DeskUndoRecord[]) => void = () => {};
    window.ragonWindowType = "electron";
    window.electronBridge = {
      sendMessageFromView: async (message: Sent) => {
        if (message.type === "desk/undo-list") return kept;
        if (message.type !== "desk/undo") return null;
        asked.push(message);
        await new Promise<void>((done) => { finish = (after) => { kept = after; done(); }; });
        return { restored: 1, savedPresent: null };
      },
    } as unknown as typeof window.electronBridge;
    const server = serverFor(() => [file("report.txt")]);
    await show(<DeskWorkspace root={root} turns={[]} turnDiff={null} client={server.client} listen={server.listen} editor={null}
      detailsOpen={false} onToggleDetails={() => {}} onMention={() => {}} notice={() => {}} undoAvailable={true} />);
    return { asked, finish: (after: DeskUndoRecord[]) => act(async () => finish(after)) };
  }
  const change = () => host.querySelector<HTMLButtonElement>(".desk-undo-change");
  const task = () => host.querySelector<HTMLButtonElement>(".desk-undo-task");
  const back = () => host.querySelector<HTMLButtonElement>(".desk-undo-back");
  const record = (id: number, more: Partial<DeskUndoRecord> = {}): DeskUndoRecord => ({ id, created_at: id, task_id: "t", kind: "before_change", ...more });

  it("Bring it back asks the app to bring the undone change back to this folder, and says so (#3483)", async () => {
    const undone = [record(1, { task_start: true }), record(2, { kind: "before_undo", stepped_to: 1 })];
    const app = await mountUndo(undone);
    await vi.waitFor(() => expect(back()).not.toBeNull());
    await click(back());
    expect(app.asked).toEqual([{ type: "desk/undo", dir: root, target: "back" }]);
    await app.finish([record(1, { task_start: true })]);
    expect(host.querySelector(".desk-undo-said")?.textContent).toBe("The change is back.");
    // Nothing left to bring back: the button goes.
    expect(back()).toBeNull();
  });

  it("are off while an undo runs and when there is nothing for them to do (#3486)", async () => {
    // No snapshot marks the start of the task: there is a last change to undo, no whole task.
    const app = await mountUndo([record(1)]);
    await vi.waitFor(() => expect(change()).not.toBeNull());
    expect(change()!.disabled).toBe(false);
    expect(task()!.disabled).toBe(true);

    await click(change());
    expect([change()!.disabled, task()!.disabled]).toEqual([true, true]);
    await click(change());
    expect(app.asked).toEqual([{ type: "desk/undo", dir: root, target: "change" }]);

    // The undo was the last thing there was: the folder has no snapshot now, only the answer is shown.
    await app.finish([]);
    expect([change()!.disabled, task()!.disabled]).toEqual([true, true]);
  });
});
