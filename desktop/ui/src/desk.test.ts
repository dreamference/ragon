import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";

import { localReference } from "./artifacts";
import { DeskHeaderSwitch, DeskWorkspaceContent } from "./DeskView";
import { DeskFolderSession, deskViewField, turnDeskSteps, describeDeskCommand, ensureDeskFolder, folderViewMode, inTaskFolder, otherSpellings, withFolderView } from "./desk";
import { DEFAULT_PREFS, loadPrefs, savePrefs } from "./prefs";
import type { Thread } from "./protocol/v2/Thread";
import type { ThreadItem } from "./protocol/v2/ThreadItem";
import { ScriptedServer } from "./scripted-server";
import { initialState, reduce, type TurnView } from "./store";

const root = "/work/documents";
const file = (fileName: string) => ({ fileName, isFile: true, isDirectory: false });
const completed = {
  id: "turn", status: "completed", items: [], itemsView: "full", error: null,
  startedAt: null, completedAt: null, durationMs: null,
};
const command = (id: string, text: string, output: string | null = null): Extract<ThreadItem, { type: "commandExecution" }> => ({
  type: "commandExecution", id, command: text, cwd: root, source: "agent",
  status: "completed", commandActions: [], exitCode: 0, aggregatedOutput: output,
  pluginId: null, scriptPath: null, processId: null, durationMs: null,
});

afterEach(() => vi.unstubAllGlobals());

describe("the plain Work view", () => {
  it("opens every folder in the normal Work view: Git, package-only and document folders alike (DK-4)", () => {
    for (const folder of ["/work/git", "/work/git/examples", "/work/site", "/work/solution", root, "/work/empty"]) {
      expect(folderViewMode(folder, {})).toBe("code");
      expect(folderViewMode(folder, undefined)).toBe("code");
    }
    expect(folderViewMode(null, {})).toBe("code");
    // Junk saved values never switch the view.
    expect(folderViewMode(root, { [root]: "plain" })).toBe("code");
  });

  it("stores the header switch per folder across a preference reload", async () => {
    const storage = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => storage.get(key) ?? null,
      setItem: (key: string, value: string) => storage.set(key, value),
    });
    const first = folderViewMode(root, DEFAULT_PREFS.folderViews);
    expect(first).toBe("code");
    expect(renderToStaticMarkup(createElement(DeskHeaderSwitch, { mode: first, onToggle: () => {} }))).toContain("Show as files");

    await savePrefs(DEFAULT_PREFS, { folderViews: withFolderView(DEFAULT_PREFS.folderViews, root, "files") });
    const reopened = await loadPrefs();
    const remembered = folderViewMode(root + "/", reopened.folderViews);
    expect(remembered).toBe("files");
    expect(renderToStaticMarkup(createElement(DeskHeaderSwitch, { mode: remembered, onToggle: () => {} }))).toContain("Show as code");
    expect(folderViewMode("/work/another", reopened.folderViews)).toBe("code");
  });

  it("shows a DOCX in the file list and its existing office preview after a streamed turn", async () => {
    let entries = [file("budget.csv"), file("ignore.rs")];
    const server = new ScriptedServer({
      "fs/readDirectory": () => ({ entries }),
      "fs/watch": () => ({}),
      "fs/unwatch": () => ({}),
    });
    const session = new DeskFolderSession(root, server.client, server.listen);
    let state = reduce(initialState, {
      type: "opened", thread: { id: "task", cwd: root, turns: [], preview: "" } as unknown as Thread,
    });
    const stop = server.listen((notification) => {
      state = reduce(state, { type: "notification", notification });
      session.setTurns(state.threads.task.turns);
    });

    try {
      await session.start();
      server.notify("turn/started", { threadId: "task", turn: { ...completed, status: "inProgress" } });
      server.notify("turn/plan/updated", {
        threadId: "task", turnId: "turn", explanation: null, plan: [{ step: "Draft the report", status: "completed" }],
      });
      server.notify("item/completed", {
        threadId: "task", turnId: "turn", item: command("write", `python3 -c 'doc.save("report.docx")'`),
      });
      server.notify("item/completed", {
        threadId: "task", turnId: "turn",
        item: command("check", "ragon desk check report.docx", "Opened report.docx.\n4 pages.\n\ntmp/check/report.docx/page-1.png\n/outside/tmp/check/report.docx/ignore.png"),
      });
      entries = [...entries, file("report.docx")];

      const updated = new Promise<void>((resolve) => {
        const unsubscribe = session.subscribe(() => {
          if (state.threads.task.activeTurnId || session.snapshot().producedFile !== root + "/report.docx") return;
          unsubscribe();
          resolve();
        });
      });
      server.notify("turn/completed", { threadId: "task", turn: completed });
      await updated;

      const snapshot = session.snapshot();
      expect(snapshot.files.map(({ name, mark }) => [name, mark])).toEqual([["budget.csv", null], ["report.docx", "new"]]);
      expect(snapshot.selectedFile).toBe(root + "/report.docx");
      expect(snapshot.checkPages).toEqual([root + "/tmp/check/report.docx/page-1.png"]);
      const html = renderToStaticMarkup(createElement(DeskWorkspaceContent, {
        root, snapshot, client: server.client, listen: server.listen, editor: null, turnDiff: null,
        openDirs: new Set<string>(), detailsOpen: false, onToggleDetails: () => {}, onMention: () => {},
        notice: () => {}, selectFile: () => {}, toggleSubfolder: () => {}, refresh: () => {},
      }));
      expect(html).toContain('data-path="/work/documents/report.docx"');
      expect(html).toContain("What Ragon made");
      expect(html).toContain('class="artifact-view"');
      expect(html).toContain("What Ragon looked at");
      expect(html).toContain("Draft the report");
      expect(html).toContain("Wrote report.docx");
      expect(html).toContain("Checked report.docx: 4 pages, no problems");
      expect(html).toContain("Show details");
    } finally {
      stop();
      session.stop();
    }
  });

  it("uses the measured PDF page count when the filename contains a different count", () => {
    const checked = command("check", 'ragon desk check "12 pages.pdf"', "Opened 12 pages.pdf.\n1 page.\n");
    expect(describeDeskCommand(checked, root).text).toBe("Checked 12 pages.pdf: 1 page, no problems");
  });

  it("leaves out the page count when only the text excerpt contains one", () => {
    const checked = command("check", "ragon desk check report.docx", [
      "Looked at as text only: LibreOffice is not installed",
      "Page count and empty pages are unavailable without a rendered document.",
      "",
      "Text excerpt",
      "12 pages.",
    ].join("\n"));
    expect(describeDeskCommand(checked, root).text).toBe("Checked report.docx: no problems");
  });

  it("keeps the preview on the latest output, including an opaque script or an unopened subfolder", async () => {
    let entries = [file("budget.csv"), { fileName: "exports", isFile: false, isDirectory: true }];
    const server = new ScriptedServer({
      "fs/readDirectory": ({ path }) => ({ entries: path === root ? entries : [file("report.docx")] }),
      "fs/watch": () => ({}),
      "fs/unwatch": () => ({}),
    });
    const session = new DeskFolderSession(root, server.client, server.listen);
    const turn = (id: string, text: string): TurnView => ({
      id, status: "completed", items: [command(id, text)], error: null, diff: null,
    });

    try {
      await session.start();
      const first = turn("first", `python3 -c 'doc.save("exports/report.docx")'`);
      session.setTurns([first]);
      await session.refresh(first);
      expect(session.snapshot().selectedFile).toBe(root + "/exports/report.docx");

      entries = [...entries, file("summary.docx")];
      const second = turn("second", "python3 make_summary.py");
      session.setTurns([first, second]);
      await session.refresh(second);
      expect(session.snapshot().selectedFile).toBe(root + "/summary.docx");
      expect(session.snapshot().marks.get(root + "/summary.docx")).toBe("new");
    } finally {
      session.stop();
    }
  });

  it("keeps local document references inside the task folder", () => {
    const document = root + "/exports/report.html";
    expect(inTaskFolder(root, localReference(document, "../images/chart.png")!)).toBe(true);
    expect(inTaskFolder(root, localReference(document, "../../other/chart.png")!)).toBe(false);
  });

  it("creates the default folder on selection and reuses it on subsequent selections", async () => {
    let exists = false;
    const server = new ScriptedServer({
      "fs/readDirectory": () => {
        if (!exists) throw new Error("Missing");
        return { entries: [] };
      },
      "command/exec": ({ cwd, command: argv }) => {
        expect(cwd).toBe("/example");
        expect(argv).toEqual(["mkdir", "-p", "Documents/Ragon"]);
        exists = true;
        return { exitCode: 0, stdout: "", stderr: "" };
      },
    });
    expect(await ensureDeskFolder(server.client, "/example")).toBe("/example/Documents/Ragon");
    expect(await ensureDeskFolder(server.client, "/example")).toBe("/example/Documents/Ragon");
    expect(server.methods().filter((method) => method === "command/exec")).toHaveLength(1);
  });

  it.each([
    ["D:\\p", "D:\\p\\Documents\\Ragon"],
    ["D:/p/", "D:\\p\\Documents\\Ragon"],
    ["\\\\host\\share\\p", "\\\\host\\share\\p\\Documents\\Ragon"],
  ])("finds the default folder below %s in its repository on Windows", async (home, root) => {
    const server = new ScriptedServer({ "fs/readDirectory": () => ({ entries: [] }) });
    const folder = await ensureDeskFolder(server.client, home);
    expect(folder).toBe(root);
  });
});

describe("saved folder choices on Windows (#2561)", () => {
  it("finds a choice saved under another spelling of the same folder", () => {
    // 0.9.11 saved the default folder with the mixed spelling; separators do not tell folders apart there.
    const saved = { "D:\\p/Documents/Ragon": "files" };
    expect(folderViewMode("D:\\p\\Documents\\Ragon", saved)).toBe("files");
    expect(deskViewField("D:\\p\\Documents\\Ragon\\", saved)).toEqual({ deskView: "files" });
    // Case does in some folders: a name in another case counts once the disk says it is this folder (#2803).
    const other = { "D:\\p\\Documents\\Ragon": "files" };
    const same = otherSpellings("d:\\P\\documents\\ragon", other);
    expect(same).toEqual(["D:\\p\\Documents\\Ragon"]);
    expect(folderViewMode("d:\\P\\documents\\ragon", other, same)).toBe("files");
    expect(folderViewMode("D:\\p\\Documents\\Ragon2", saved)).toBe("code");
  });

  it("replaces the old spelling when the choice changes, and keeps case apart elsewhere", () => {
    const next = withFolderView({ "D:\\p/Documents/Ragon": "files" }, "D:\\p\\Documents\\Ragon", "code");
    expect(next).toEqual({ "D:\\p\\Documents\\Ragon": "code" });
    expect(folderViewMode("/work/App", { "/work/app": "files" })).toBe("code");
  });
});

describe("saved folder choices under an 8.3 short name on Windows (#2561)", () => {
  it("offers a short-name spelling of the folder to the disk, and takes what it says is the same folder", () => {
    const saved = { "D:\\p\\DOCUME~1\\Ragon": "files" as const, "D:\\p\\Other": "code" as const };
    // Opened by its long name: the short spelling is a name to ask the disk about; a plain other folder is not.
    const same = otherSpellings("D:\\p\\Documents\\Ragon", saved);
    expect(same).toEqual(["D:\\p\\DOCUME~1\\Ragon"]);
    expect(folderViewMode("D:\\p\\Documents\\Ragon", saved, same)).toBe("files");
    // Saved by its long name and opened by the short one.
    const longSaved = { "D:\\p\\Documents\\Ragon": "files" as const, "D:\\p\\Other": "code" as const };
    const back = otherSpellings("D:\\p\\DOCUME~1\\Ragon", longSaved);
    expect(back).toContain("D:\\p\\Documents\\Ragon");
    expect(withFolderView(saved, "D:\\p\\Documents\\Ragon", "code", same)).toEqual({ "D:\\p\\Other": "code", "D:\\p\\Documents\\Ragon": "code" });
    // Without the disk's word the names stay apart, and a folder that merely has a tilde is not offered.
    expect(folderViewMode("D:\\p\\Documents\\Ragon", saved)).toBe("code");
    expect(otherSpellings("D:\\p\\Documents\\Ragon", { "D:\\p\\Documents\\Ragon~notes": "files" })).toEqual([]);
    expect(otherSpellings("/w/DOCUME~1", { "/w/Documents": "files" })).toEqual([]);
  });
});

describe("an 8.3 short-name spelling is offered only within the same drive or share (#2561)", () => {
  const offered = (cwd: string, name: string) => otherSpellings(cwd, { [name]: "files" }).length === 1;
  it("offers the same share, the same drive and equal other segments", () => {
    expect(offered("\\\\srv\\share\\Documents\\Ragon", "\\\\SRV\\Share\\DOCUME~1\\Ragon")).toBe(true);
    expect(offered("C:\\w\\PROGRA~1\\ragon", "c:\\w\\Program Files\\ragon")).toBe(true);
  });
  it("never offers a network path for a local folder, nor the reverse", () => {
    expect(offered("C:\\w\\PROGRA~1\\ragon\\app", "\\\\fileserver\\team\\project")).toBe(false);
    expect(offered("C:\\w\\dev\\ragon\\app", "\\\\fileserver\\team\\DOCUME~1")).toBe(false);
    expect(offered("C:\\w\\dev\\ragon\\app", "\\\\fileserver\\team\\DOCUME~1\\x")).toBe(false);
    expect(offered("C:\\w\\PROGRA~1\\app", "\\\\fileserver\\team")).toBe(false);
    expect(offered("\\\\fileserver\\team\\DOCUME~1", "C:\\w\\PROGRA~1\\app")).toBe(false);
  });
  it("never offers another server, share, drive or segment", () => {
    expect(offered("\\\\srv1\\shareA\\DOCUME~1\\app", "\\\\srv2\\shareB\\Documents\\app")).toBe(false);
    expect(offered("\\\\srv\\shareA\\DOCUME~1\\app", "\\\\srv\\shareB\\Documents\\app")).toBe(false);
    expect(offered("C:\\w\\DOCUME~1\\app", "D:\\w\\Documents\\app")).toBe(false);
    expect(offered("D:\\p\\Documents\\Ragon", "D:\\x\\DOCUME~1\\Other")).toBe(false);
    expect(offered("D:\\p\\Documents\\Ragon", "D:\\p\\DOCUME~1\\Other")).toBe(false);
    expect(offered("D:\\DOCUME~1", "D:\\")).toBe(false);
  });
});

describe("folders on Windows that differ in case only, or have the verbatim prefix (#2803)", () => {
  it("keeps the choices of two folders apart, and moves one the disk knows as the same", () => {
    const saved = { "C:\\w\\App": "files" as const };
    expect(folderViewMode("C:\\w\\app", saved)).toBe("code");
    expect(deskViewField("C:\\w\\app", saved)).toEqual({});
    expect(withFolderView(saved, "C:\\w\\app", "code")).toEqual({ "C:\\w\\App": "files", "C:\\w\\app": "code" });
    expect(withFolderView(saved, "C:\\w\\app", "code", ["C:\\w\\App"])).toEqual({ "C:\\w\\app": "code" });
    expect(otherSpellings("/w/app", { "/w/App": "files" })).toEqual([]);
  });

  it.each([
    ["\\\\?\\D:\\p\\Documents\\Ragon", "D:\\p\\Documents\\Ragon"],
    ["\\\\?\\UNC\\server\\share\\repo", "\\\\server\\share\\repo"],
  ])("takes %s for the plain name, both ways", (verbatim, plain) => {
    expect(folderViewMode(verbatim, { [plain]: "files" })).toBe("files");
    expect(folderViewMode(plain, { [verbatim]: "files" })).toBe("files");
    expect(withFolderView({ [verbatim]: "files" }, plain, "code")).toEqual({ [plain]: "code" });
  });
});

describe("deskViewField", () => {
  it("names the header's choice for the folder, and nothing when the user has not chosen", () => {
    const saved = { "/home/u/Docs": "files", "/home/u/code": "code", "/home/u/odd": "sideways" };
    expect(deskViewField("/home/u/Docs/", saved)).toEqual({ deskView: "files" });
    expect(deskViewField("/home/u/code", saved)).toEqual({ deskView: "code" });
    expect(deskViewField("/home/u/odd", saved)).toEqual({});
    expect(deskViewField("/home/u/other", saved)).toEqual({});
    expect(deskViewField("", saved)).toEqual({});
    expect(deskViewField(null, undefined)).toEqual({});
  });
});

it("lists a file entry that names no operation as changed, not as written (tracker #3967)", () => {
  const item = { type: "fileChange", id: "f1", status: "completed", changes: [{ path: "odd.docx" }, { path: "new.docx", kind: { type: "add" }, diff: "x" }] };
  const turn = { id: "u1", status: "completed", items: [item], error: null, diff: null } as never;
  expect(turnDeskSteps([turn], "/work/documents").map((step) => step.text)).toEqual(["Changed odd.docx", "Wrote new.docx"]);
});

it("keeps the view of a folder whose name ends with a space apart from its neighbour's (dreamference/ragon-tracker#3874)", () => {
  const saved = withFolderView({}, "/w/task ", "files");
  expect(folderViewMode("/w/task ", saved)).toBe("files");
  expect(folderViewMode("/w/task", saved)).toBe("code");
  expect(deskViewField("/w/task", saved)).toEqual({});
  expect(deskViewField("/w/task /", saved)).toEqual({ deskView: "files" });
});
