// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { webSession, webWindowOwner } from "./admin/transport";
import { ProjectDialog, giveFolder } from "./ProjectDialog";
import type { DropEntry } from "./projectDrop";
import type { Project } from "./protocol/v2/Project";
import { RpcError, type RpcClient } from "./rpc";

const knowledge = vi.hoisted(() => ({
  available: vi.fn(() => true),
  list: vi.fn(async (_id: string): Promise<{ name: string; path: string; size: number }[]> => []),
  remove: vi.fn(async (_id: string, _name: string): Promise<{ name: string; path: string; size: number }[]> => []),
}));
const folders = vi.hoisted(() => {
  class ProjectFolderError extends Error {
    constructor(message: string, readonly code: string) {
      super(message);
    }
  }
  return {
    ProjectFolderError,
    create: vi.fn(async (_name: string) => "/srv/ragon-projects/ann/delta"),
    remove: vi.fn(async (_folder: string) => undefined),
    own: vi.fn(async (_folder: string) => false),
    write: vi.fn(async (_folder: string, path: string, _file: Blob) => path),
  };
});
vi.mock("./bridge", () => ({
  knowledge,
  ProjectFolderError: folders.ProjectFolderError,
  projectFolders: { inDesktop: () => false, create: folders.create, remove: folders.remove, own: folders.own, write: folders.write },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
type DialogProps = Parameters<typeof ProjectDialog>[0];
const SAMPLE: Project = {
  id: "p1", name: "Alpha", roots: [{ path: "/srv/ragon-projects/ann/alpha" }],
  metadata: { "ragon.instructions": "Be brief" }, position: 0, createdAt: 1, updatedAt: 2, recencyAt: null,
};
let host: HTMLDivElement;
let root: Root;
let request: ReturnType<typeof vi.fn>;
beforeEach(() => {
  vi.clearAllMocks();
  request = vi.fn(async () => ({ project: SAMPLE }));
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});
function renderDialog(overrides: Partial<DialogProps> = {}): DialogProps {
  const props: DialogProps = {
    client: { request } as unknown as RpcClient, project: null, names: ["Alpha"],
    onSaved: vi.fn(), onClose: vi.fn(), notice: vi.fn(), account: { read: async () => "ann", last: () => "ann" }, ...overrides,
  };
  act(() => root.render(<ProjectDialog {...props} />));
  return props;
}
function button(label: string): HTMLButtonElement {
  const found = Array.from(host.querySelectorAll("button")).find((btn) => btn.textContent?.trim() === label || btn.getAttribute("aria-label") === label);
  if (!found) throw new Error(`no button ${label}`);
  return found;
}
function field(label: string): HTMLInputElement | HTMLTextAreaElement {
  const found = host.querySelector<HTMLInputElement | HTMLTextAreaElement>(`[aria-label="${label}"]`);
  if (!found) throw new Error(`no field ${label}`);
  return found;
}
function type(label: string, value: string): void {
  const el = field(label);
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
    el.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
function choose(files: File[]): void {
  const input = host.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { configurable: true, value: files });
  act(() => {
    input.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

describe("ProjectDialog", () => {
  it("bug #5748: candidate confirmation does not create a project", async () => {
    renderDialog();
    type("Name", "Delta");
    const press = async (isComposing: boolean) => {
      await act(async () => {
        field("Name").dispatchEvent(new KeyboardEvent("keydown", {
          key: "Enter", isComposing, bubbles: true, cancelable: true,
        }));
      });
    };
    await press(true);
    expect(folders.create).not.toHaveBeenCalled();
    expect(request).not.toHaveBeenCalled();
    await press(false);
    expect(request).toHaveBeenCalledWith("project/create", expect.objectContaining({ name: "Delta" }));
  });

  it("shows the owner's layout and nothing else: no path, no folder field, no long explanation", () => {
    renderDialog();
    expect(host.querySelector("h2")?.textContent).toBe("New project");
    expect(field("Name").getAttribute("placeholder")).toBe("Website redesign");
    expect(host.textContent).toContain("What do you want to work on? (optional)");
    expect(field("What do you want to work on?").getAttribute("placeholder")).toBe("Speed up the search page");
    expect(host.textContent).toContain("Context (optional)");
    expect(host.textContent).toContain("Drop in files or folders, or add manually");
    expect(host.querySelector('[aria-label="Add files"]')).toBeTruthy();
    expect(Array.from(host.querySelectorAll(".project-buttons button"), (each) => each.textContent)).toEqual(["Cancel", "Create project"]);
    expect(host.textContent).not.toMatch(/\/path|primary|AGENTS\.md|Knowledge files|Folders/);
    expect(host.querySelectorAll("input:not([type=file]), textarea")).toHaveLength(2);
  });

  it("creates a project from its name alone in the folder Ragon makes for it", async () => {
    const props = renderDialog();
    type("Name", " Delta ");
    await act(async () => button("Create project").click());
    expect(folders.create).toHaveBeenCalledWith("Delta");
    const [method, params] = request.mock.calls[0] as [string, { name: string; roots: { path: string }[]; metadata: Record<string, string> }];
    expect(method).toBe("project/create");
    expect(params.name).toBe("Delta");
    expect(params.roots).toEqual([{ path: "/srv/ragon-projects/ann/delta" }]);
    expect(params.metadata).toEqual({});
    expect(props.onSaved).toHaveBeenCalledWith(SAMPLE);
  });

  it("keeps what the user wants to work on as the project's instructions", async () => {
    renderDialog();
    type("Name", "Delta");
    type("What do you want to work on?", "Speed up search ");
    await act(async () => button("Create project").click());
    expect((request.mock.calls[0][1] as { metadata: Record<string, string> }).metadata).toEqual({ "ragon.instructions": "Speed up search" });
  });

  it("copies added files into the new project's folder after it is made", async () => {
    renderDialog();
    type("Name", "Delta");
    choose([new File(["a"], "notes.md"), new File(["b"], "plan.pdf")]);
    expect(Array.from(host.querySelectorAll(".project-context-items li"), (each) => each.textContent)).toEqual(["notes.md", "plan.pdf"]);
    act(() => button("Remove plan.pdf").click());
    await act(async () => button("Create project").click());
    expect(folders.write).toHaveBeenCalledTimes(1);
    expect(folders.write.mock.calls[0].slice(0, 2)).toEqual(["/srv/ragon-projects/ann/delta", "notes.md"]);
  });

  it("copies no more files once the window is another account's (#4288)", async () => {
    let last = "ann";
    folders.write.mockImplementationOnce(async (_folder, path) => { last = "bob"; return path; });
    const props = renderDialog({ account: { read: async () => last, last: () => last } });
    type("Name", "Delta");
    choose([new File(["a"], "notes.md"), new File(["b"], "plan.pdf")]);
    await act(async () => button("Create project").click());
    expect(folders.write.mock.calls.map((call) => call[1])).toEqual(["notes.md"]);
    expect(props.notice).toHaveBeenCalledWith("The project was made, but 1 file was not added.");
  });

  it("copies no more files once another account signed in and the window has not noticed (#4288)", async () => {
    let now = "ann";
    folders.write.mockImplementationOnce(async (_folder, path) => { now = "bob"; return path; });
    const props = renderDialog({ account: { read: async () => now, last: () => "ann" } });
    type("Name", "Delta");
    choose([new File(["a"], "notes.md"), new File(["b"], "plan.pdf"), new File(["c"], "last.txt")]);
    await act(async () => button("Create project").click());
    expect(folders.write.mock.calls.map((call) => call[1])).toEqual(["notes.md"]);
    expect(props.notice).toHaveBeenCalledWith("The project was made, but 2 files were not added.");
  });

  it("removes no knowledge file for a window that is another account's by now (#4288)", async () => {
    knowledge.list.mockResolvedValueOnce([{ name: "guide.md", path: "/k/guide.md", size: 3 }]);
    let now = "ann";
    renderDialog({ project: SAMPLE, account: { read: async () => now, last: () => "ann" } });
    await act(async () => {});
    now = "bob";
    await act(async () => button("Remove guide.md").click());
    expect(knowledge.remove).not.toHaveBeenCalled();
  });

  describe("in a browser (#4288)", () => {
    const browser = { read: () => webSession().then(webWindowOwner), last: () => null };
    const node = { status: 200, me: { username: "ann", role: "user" } as object, setup: { accounts: true, local: true } as object };
    let token: string | null;
    beforeEach(() => {
      token = "session-token";
      Object.assign(node, { status: 200, me: { username: "ann", role: "user" }, setup: { accounts: true, local: true } });
      vi.stubGlobal("localStorage", { getItem: (key: string) => (key === "ragon.account.token" ? token : null) });
      vi.stubGlobal("fetch", vi.fn(async (url: string) => (url === "/ragon/v1/setup" ? Response.json(node.setup) : Response.json(node.me, { status: node.status }))));
    });
    afterEach(() => vi.unstubAllGlobals());
    /** Opens the dialog, writes the project and presses Create. */
    async function save(): Promise<DialogProps> {
      const props = renderDialog({ account: browser });
      await act(async () => { await new Promise((done) => setTimeout(done, 0)); });
      type("Name", "Delta");
      type("What do you want to work on?", "A private plan");
      await act(async () => { button("Create project").click(); await new Promise((done) => setTimeout(done, 0)); });
      return props;
    }

    it("saves for an account the node confirms, and for a node without accounts", async () => {
      await save();
      expect(request).toHaveBeenCalledTimes(1);
      act(() => root.unmount());
      root = createRoot(host);
      token = null;
      node.setup = { accounts: false, local: true };
      await save();
      expect(request).toHaveBeenCalledTimes(2);
    });

    it.each<[string, () => void]>([
      ["a sign-in the node refuses", () => { node.status = 401; node.me = { error: { code: "invalid_token" } }; }],
      ["a sign-in the node cannot confirm", () => { node.status = 503; node.me = {}; }],
      ["no sign-in on a node with accounts", () => { token = null; }],
    ])("makes nothing for %s, and keeps the text", async (_what, now) => {
      now();
      const props = await save();
      expect(folders.create).not.toHaveBeenCalled();
      expect(request).not.toHaveBeenCalled();
      expect(props.onSaved).not.toHaveBeenCalled();
      expect((field("What do you want to work on?") as HTMLTextAreaElement).value).toBe("A private plan");
    });

    it("does not send the text when the sign-in is refused, or another key is kept, while the folder is made", async () => {
      const folder = "/projects/review-fixture";
      folders.create.mockImplementationOnce(async () => { node.status = 401; node.me = {}; return folder; });
      await save();
      expect(request).not.toHaveBeenCalled();
      expect(folders.remove.mock.calls).toEqual([[folder]]);
      act(() => root.unmount());
      root = createRoot(host);
      token = "sk-ragon-1";
      folders.create.mockImplementationOnce(async () => { token = "sk-ragon-2"; return folder; });
      await save();
      expect(request).not.toHaveBeenCalled();
      expect(folders.remove.mock.calls).toEqual([[folder], [folder]]);
    });
  });

  it("changes no project for a window that is another account's by now (#4288)", async () => {
    let now = "ann";
    const props = renderDialog({ project: SAMPLE, account: { read: async () => now, last: () => now } });
    now = "bob";
    await act(async () => button("Save").click());
    expect(request).not.toHaveBeenCalled();
    expect(props.onSaved).not.toHaveBeenCalled();
  });

  it("leaves out a file over the limit and says so", () => {
    renderDialog();
    const big = new File(["x"], "huge.iso");
    Object.defineProperty(big, "size", { value: 26 * 1024 * 1024 });
    choose([big]);
    expect(host.querySelectorAll(".project-context-items li")).toHaveLength(0);
    expect(host.querySelector('[role="alert"]')?.textContent).toBe("huge.iso is larger than 25 MB and was left out.");
  });

  describe("the drop target (#3535)", () => {
    it.each([".project-drop", ".project-context-head button"])("opens the file chooser from %s, and what is picked there joins the list", async (opener) => {
      renderDialog();
      const chooser = host.querySelector<HTMLInputElement>('.project-context input[type="file"]')!;
      // More than one file may be picked at a time.
      expect(chooser.multiple).toBe(true);
      const opened = vi.fn();
      chooser.addEventListener("click", opened);
      expect(opened).not.toHaveBeenCalled();
      await act(async () => host.querySelector<HTMLButtonElement>(opener)!.click());
      expect(opened).toHaveBeenCalledTimes(1);
      choose([new File(["a"], "notes.md"), new File(["b"], "plan.pdf")]);
      expect(rows()).toEqual(["notes.md", "plan.pdf"]);
    });

    const target = () => host.querySelector<HTMLElement>(".project-context")!;
    const rows = () => Array.from(host.querySelectorAll(".project-context-items li"), (each) => each.textContent);
    const drag = (type: "dragover" | "dragleave") => {
      const event = new Event(type, { bubbles: true, cancelable: true });
      act(() => { target().dispatchEvent(event); });
      return event;
    };
    /** Lets go of `files` over the target, the way a browser without entries gives them, or of `entries`. */
    const drop = async (given: { files?: File[]; entries?: DropEntry[] }) => {
      const event = new Event("drop", { bubbles: true, cancelable: true });
      Object.defineProperty(event, "dataTransfer", {
        value: { files: given.files ?? [], items: (given.entries ?? []).map((entry) => ({ webkitGetAsEntry: () => entry })) },
      });
      await act(async () => { target().dispatchEvent(event); });
      return event;
    };
    const file = (name: string, text: string): DropEntry => ({ name, isFile: true, isDirectory: false, file: (done) => done(new File([text], name)) });
    const folder = (name: string, entries: DropEntry[]): DropEntry => ({
      name, isFile: false, isDirectory: true,
      createReader: () => {
        const batches = [entries, []];
        return { readEntries: (done) => done(batches.shift()!) };
      },
    });
    const written = () => Promise.all(folders.write.mock.calls.map(async ([into, path, blob]) => [into, path, await blob.text()]));

    it("lights up while files are held over it, and takes the drop instead of the browser", async () => {
      renderDialog();
      expect(target().classList.contains("dragging")).toBe(false);
      // Cancelled, or the browser refuses the drop and opens the file in the window instead.
      expect(drag("dragover").defaultPrevented).toBe(true);
      expect(target().classList.contains("dragging")).toBe(true);
      drag("dragleave");
      expect(target().classList.contains("dragging")).toBe(false);
      drag("dragover");
      expect((await drop({ files: [new File(["a"], "notes.md")] })).defaultPrevented).toBe(true);
      expect(target().classList.contains("dragging")).toBe(false);
    });

    it("lists the dropped files and copies them into the new project's folder", async () => {
      renderDialog();
      type("Name", "Delta");
      await drop({ files: [new File(["first"], "notes.md"), new File(["second"], "plan.pdf")] });
      expect(rows()).toEqual(["notes.md", "plan.pdf"]);
      await act(async () => button("Create project").click());
      expect(await written()).toEqual([
        ["/srv/ragon-projects/ann/delta", "notes.md", "first"],
        ["/srv/ragon-projects/ann/delta", "plan.pdf", "second"],
      ]);
    });

    it("takes a dropped folder with its layout, without its .git, beside the files already there", async () => {
      renderDialog();
      type("Name", "Delta");
      await drop({ files: [new File(["first"], "notes.md")] });
      await drop({ entries: [folder("site", [file("index.html", "page"), folder("css", [file("main.css", "style")]), folder(".git", [file("HEAD", "ref")])])] });
      expect(rows()).toEqual(["notes.md", "site2 files"]);
      await act(async () => button("Create project").click());
      expect(await written()).toEqual([
        ["/srv/ragon-projects/ann/delta", "notes.md", "first"],
        ["/srv/ragon-projects/ann/delta", "site/index.html", "page"],
        ["/srv/ragon-projects/ann/delta", "site/css/main.css", "style"],
      ]);
    });

    it("leaves a dropped file over the limit out, says so, and keeps the others", async () => {
      renderDialog();
      const big = new File(["x"], "huge.iso");
      Object.defineProperty(big, "size", { value: 26 * 1024 * 1024 });
      await drop({ files: [big, new File(["a"], "notes.md")] });
      expect(rows()).toEqual(["notes.md"]);
      expect(host.querySelector('[role="alert"]')?.textContent).toBe("huge.iso is larger than 25 MB and was left out.");
    });

    it("says why when a dropped file cannot be read", async () => {
      const props = renderDialog();
      const gone = new Error("the file moved");
      await drop({ entries: [{ name: "gone.txt", isFile: true, isDirectory: false, file: (_done, failed) => failed!(gone) }] });
      expect(props.notice).toHaveBeenCalledWith(gone);
      expect(rows()).toEqual([]);
    });
  });

  it("refuses a blank name and a name the account already has, before anything is made", async () => {
    renderDialog();
    await act(async () => button("Create project").click());
    expect(host.querySelector('[role="alert"]')?.textContent).toBe("Give the project a name.");
    type("Name", "alpha");
    await act(async () => button("Create project").click());
    expect(host.querySelector('[role="alert"]')?.textContent).toBe("You already have a project called alpha.");
    expect(folders.create).not.toHaveBeenCalled();
    expect(request).not.toHaveBeenCalled();
  });

  it("shows the node's refusal kindly and makes no project", async () => {
    folders.create.mockRejectedValueOnce(new folders.ProjectFolderError("You already have a project called Delta.", "taken"));
    renderDialog();
    type("Name", "Delta");
    await act(async () => button("Create project").click());
    expect(host.querySelector('[role="alert"]')?.textContent).toBe("You already have a project called Delta.");
    expect(request).not.toHaveBeenCalled();
  });

  it("keeps the new project's folder when the project/create answer is lost (#6185)", async () => {
    const failure = new Error("connection closed");
    request.mockRejectedValueOnce(failure);
    const props = renderDialog();
    type("Name", "Delta");
    await act(async () => button("Create project").click());
    expect(request).toHaveBeenCalledWith("project/create", expect.objectContaining({ name: "Delta" }));
    expect(props.notice).toHaveBeenCalledWith(failure);
    expect(folders.remove).not.toHaveBeenCalled();
  });

  it("bug #6487: Cancel during folder creation prevents project creation", async () => {
    let finishFolder!: (folder: string) => void;
    folders.create.mockReturnValueOnce(new Promise((resolve) => { finishFolder = resolve; }));
    const props = renderDialog();
    type("Name", "Delta");
    await act(async () => button("Create project").click());
    expect(folders.create).toHaveBeenCalledOnce();
    act(() => button("Cancel").click());
    expect(props.onClose).toHaveBeenCalledOnce();

    const folder = SAMPLE.roots[0].path;
    await act(async () => finishFolder(folder));
    expect(request).not.toHaveBeenCalled();
    expect(folders.remove).toHaveBeenCalledWith(folder);
    expect(props.onSaved).not.toHaveBeenCalled();
  });

  it.each([
    ["Close", () => button("Close").click()],
    ["Escape", () => field("Name").dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }))],
    ["the backdrop", () => host.querySelector<HTMLElement>(".dialog-backdrop")!.click()],
    ["the window closing the dialog", () => { root.unmount(); root = createRoot(host); }],
  ])("bug #6487: leaving by %s during folder creation still makes the project (#3874)", async (_way, leave) => {
    let finishFolder!: (folder: string) => void;
    folders.create.mockReturnValueOnce(new Promise((resolve) => { finishFolder = resolve; }));
    const props = renderDialog();
    type("Name", "Delta");
    await act(async () => button("Create project").click());
    act(() => void leave());

    await act(async () => finishFolder(SAMPLE.roots[0].path));
    expect(request).toHaveBeenCalledWith("project/create", expect.objectContaining({ name: "Delta" }));
    expect(folders.remove).not.toHaveBeenCalled();
    expect(props.onSaved).toHaveBeenCalledOnce();
  });

  it("takes the empty folder back when the project could not be made", async () => {
    request.mockRejectedValueOnce(new RpcError(-32600, "refused"));
    const props = renderDialog();
    type("Name", "Delta");
    await act(async () => button("Create project").click());
    expect(folders.remove).toHaveBeenCalledWith("/srv/ragon-projects/ann/delta");
    expect(props.notice).toHaveBeenCalledWith(expect.any(Error));
    expect(props.onSaved).not.toHaveBeenCalled();
  });

  it("refuses to rename a project to another project's name (bug #6504)", async () => {
    const props = renderDialog({ project: SAMPLE, names: ["Alpha", "Beta"] });
    type("Name", " beta ");
    await act(async () => button("Save").click());
    expect(request).not.toHaveBeenCalled();
    expect(host.querySelector('[role="alert"]')?.textContent).toBe("You already have a project called beta.");
    expect(props.onSaved).not.toHaveBeenCalled();
  });

  it.each([
    ["its own unchanged name", "Alpha", ["Alpha", "Beta"]],
    ["its own name in another case", "ALPHA", ["Alpha", "Beta"]],
    ["a name another project already shares with it", "Alpha", ["Alpha", "alpha"]],
  ])("saves an edited project under %s", async (_case, wanted, names) => {
    renderDialog({ project: SAMPLE, names });
    type("Name", wanted);
    await act(async () => button("Save").click());
    expect(request.mock.calls[0]).toEqual(["project/update", expect.objectContaining({ name: wanted })]);
  });

  it("edits a project's name and instructions and never sends its folders", async () => {
    const props = renderDialog({ project: SAMPLE });
    expect(host.querySelector("h2")?.textContent).toBe("Edit project");
    expect(field("Name").value).toBe("Alpha");
    expect(field("Instructions").value).toBe("Be brief");
    expect(host.textContent).not.toContain("/srv");
    await act(async () => button("Save").click());
    const [method, params] = request.mock.calls[0] as [string, Record<string, unknown>];
    expect(method).toBe("project/update");
    expect(params).not.toHaveProperty("roots");
    expect(props.onSaved).toHaveBeenCalledWith(SAMPLE);
  });

  it("offers Context on an edited project only when its folder is one Ragon made", async () => {
    renderDialog({ project: SAMPLE });
    await act(async () => undefined);
    expect(host.querySelector(".project-context")).toBeNull();
    folders.own.mockResolvedValueOnce(true);
    act(() => root.unmount());
    root = createRoot(host);
    renderDialog({ project: SAMPLE });
    await act(async () => undefined);
    expect(folders.own).toHaveBeenLastCalledWith("/srv/ragon-projects/ann/alpha");
    expect(host.querySelector(".project-context")).toBeTruthy();
  });

  it("lists an edited project's knowledge files and removes one", async () => {
    const file = (name: string) => ({ name, path: `/data/${name}`, size: 12 });
    knowledge.list.mockResolvedValueOnce([file("style.md"), file("terms.md")]);
    knowledge.remove.mockResolvedValueOnce([file("terms.md")]);
    const onKnowledgeChange = vi.fn();
    renderDialog({ project: SAMPLE, onKnowledgeChange });
    await act(async () => undefined);
    expect(onKnowledgeChange).not.toHaveBeenCalled();
    const names = () => Array.from(host.querySelectorAll('[aria-label="Knowledge files"] li'), (each) => each.textContent);
    expect(knowledge.list).toHaveBeenCalledWith("p1");
    expect(names()).toEqual(["style.md", "terms.md"]);
    await act(async () => button("Remove style.md").click());
    expect(knowledge.remove).toHaveBeenCalledWith("p1", "style.md");
    expect(names()).toEqual(["terms.md"]);
    expect(onKnowledgeChange).toHaveBeenCalledOnce();
  });

  it("says a failed removal and reports no change", async () => {
    const failure = new Error("denied");
    knowledge.list.mockResolvedValueOnce([{ name: "style.md", path: "/data/style.md", size: 12 }]);
    knowledge.remove.mockRejectedValueOnce(failure);
    const onKnowledgeChange = vi.fn();
    const props = renderDialog({ project: SAMPLE, onKnowledgeChange });
    await act(async () => undefined);
    await act(async () => button("Remove style.md").click());
    expect(props.notice).toHaveBeenCalledWith(failure);
    expect(onKnowledgeChange).not.toHaveBeenCalled();
  });

  it("asks for no knowledge files where the page has none to offer", async () => {
    knowledge.available.mockReturnValueOnce(false);
    renderDialog({ project: SAMPLE });
    await act(async () => undefined);
    expect(knowledge.list).not.toHaveBeenCalled();
    expect(host.querySelector('[aria-label="Knowledge files"]')).toBeNull();
  });

  it("closes from Cancel, Close and Escape", () => {
    const props = renderDialog();
    act(() => button("Cancel").click());
    act(() => button("Close").click());
    act(() => field("Name").dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
    expect(props.onClose).toHaveBeenCalledTimes(3);
  });
});

describe("giveFolder", () => {
  const bare: Project = { ...SAMPLE, roots: [] };
  const made = "/srv/ragon-projects/ann/delta";
  const client = () => ({ request }) as unknown as RpcClient;
  const updates = () => request.mock.calls.filter(([method]) => method === "project/update").map(([, params]) => params);
  /** The project as the server keeps it. An update is refused before the change is made, or loses its answer after it. */
  let stored: Project;
  function serve(update: { refuse?: Error; loseAnswer?: Error; readFails?: boolean } = {}): void {
    let failed = false;
    request.mockImplementation(async (method: string, params: Partial<Project>) => {
      if (method === "project/read") {
        if (failed && update.readFails) throw new Error("the server went away");
        return { project: stored };
      }
      failed = true;
      if (update.refuse) throw update.refuse;
      stored = { ...stored, ...(params.roots ? { roots: params.roots } : {}), ...(params.metadata ? { metadata: params.metadata } : {}) };
      if (update.loseAnswer) throw update.loseAnswer;
      return { project: stored };
    });
  }
  beforeEach(() => {
    stored = bare;
    serve();
  });

  it("gives a project with no folder the one Ragon makes, and leaves an edit made meanwhile", async () => {
    stored = { ...bare, metadata: { "ragon.instructions": "Edited in another window" } };
    await expect(giveFolder(client(), bare)).resolves.toBe(made);
    expect(folders.create.mock.calls).toEqual([["Alpha"]]);
    expect(updates()).toEqual([{ projectId: "p1", roots: [{ path: made }] }]);
    expect(stored.metadata).toEqual({ "ragon.instructions": "Edited in another window" });
  });

  it("makes one folder for two requests at once, and one for each project", async () => {
    await expect(Promise.all([giveFolder(client(), bare), giveFolder(client(), bare)])).resolves.toEqual([made, made]);
    expect(folders.create).toHaveBeenCalledOnce();
    expect(updates()).toHaveLength(1);
    stored = bare;
    await Promise.all([giveFolder(client(), bare), giveFolder(client(), { ...bare, id: "p2", name: "Beta" })]);
    expect(folders.create.mock.calls.slice(1)).toEqual([["Alpha"], ["Beta"]]);
  });

  it("keeps the folder a project has by now, though the page still shows none", async () => {
    await giveFolder(client(), bare);
    await expect(giveFolder(client(), bare)).resolves.toBe(made);
    expect(folders.create).toHaveBeenCalledOnce();
    expect(updates()).toHaveLength(1);
  });

  it("takes the next number when the name's folder is there already, and passes on any other refusal", async () => {
    folders.create.mockRejectedValueOnce(new folders.ProjectFolderError("You already have a project called Alpha.", "taken"));
    await giveFolder(client(), bare);
    expect(folders.create.mock.calls).toEqual([["Alpha"], ["Alpha 2"]]);
    stored = bare;
    request.mockClear();
    folders.create.mockRejectedValueOnce(new folders.ProjectFolderError("Give the project a name with at least one letter or digit.", "no-name"));
    await expect(giveFolder(client(), bare)).rejects.toThrow("at least one letter");
    expect(updates()).toEqual([]);
  });

  it("takes the empty folder back when the server refused the change, and can be asked again", async () => {
    serve({ refuse: new RpcError(-32600, "refused") });
    await expect(giveFolder(client(), bare)).rejects.toThrow("refused");
    expect(folders.remove).toHaveBeenCalledWith(made);
    serve();
    await expect(giveFolder(client(), bare)).resolves.toBe(made);
  });

  it("keeps the folder of a change that was made though its answer was lost", async () => {
    serve({ loseAnswer: new Error("the server went away") });
    await expect(giveFolder(client(), bare)).resolves.toBe(made);
    expect(folders.remove).not.toHaveBeenCalled();
  });

  it("deletes nothing while it is not known whether the change was made", async () => {
    serve({ loseAnswer: new Error("the server went away"), readFails: true });
    await expect(giveFolder(client(), bare)).rejects.toThrow("went away");
    // Not made as far as the server says, but never refused either: it may still come.
    stored = bare;
    serve({ refuse: new Error("the server went away") });
    await expect(giveFolder(client(), bare)).rejects.toThrow("went away");
    expect(folders.remove).not.toHaveBeenCalled();
  });
});
