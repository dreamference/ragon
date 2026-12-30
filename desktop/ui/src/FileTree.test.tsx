// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { FileTree, folderError } from "./FileTree";
import type { FsReadDirectoryEntry } from "./protocol/v2/FsReadDirectoryEntry";
import type { RpcClient } from "./rpc";
import type { Listen } from "./turns";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = (method: string, params: Record<string, unknown>) => Promise<unknown>;
const entry = (fileName: string, isDirectory: boolean): FsReadDirectoryEntry => ({ fileName, isDirectory, isFile: !isDirectory });
const LISTINGS: Record<string, FsReadDirectoryEntry[]> = {
  "/work/demo": [entry("notes.txt", false), entry("src", true), entry("a.md", false)],
  "/work/demo/src": [entry("main.ts", false)],
};

let host: HTMLDivElement;
let root: Root;
let request: ReturnType<typeof vi.fn<Request>>;
const listen: Listen = () => () => {};

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  request = vi.fn<Request>(async (method, params) => {
    if (method === "fs/readDirectory") {
      const entries = LISTINGS[String(params.path)];
      if (!entries) throw new Error("Operation not permitted (os error 1)");
      return { entries };
    }
    return {};
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

async function mount(selected: string | null = null) {
  const onOpen = vi.fn<(path: string) => void>();
  const onClose = vi.fn<() => void>();
  const client = { request } as unknown as RpcClient;
  await act(async () => {
    root.render(<FileTree root="/work/demo" client={client} listen={listen} selected={selected} onOpen={onOpen} onClose={onClose} />);
  });
  return { onOpen, onClose };
}

const labels = () => [...host.querySelectorAll("[role=treeitem]")].map((node) => node.getAttribute("aria-label"));
const click = (element: Element | null) => act(async () => { (element as HTMLElement).click(); });

describe("folderError", () => {
  it("explains the macOS prompt for interrupted and refused reads", () => {
    expect(folderError("Interrupted system call (os error 4)")).toContain("answer its prompt");
    expect(folderError("Operation not permitted (os error 1)")).toContain("System Settings");
  });
  it("passes other messages through", () => {
    expect(folderError("No such file (os error 2)")).toBe("No such file (os error 2)");
  });
});

describe("FileTree", () => {
  it("lists folders before files, reads and watches the root", async () => {
    await mount();
    expect(labels()).toEqual(["src", "a.md", "notes.txt"]);
    expect(host.querySelector(".tree-root")?.textContent).toBe("demo");
    expect(request).toHaveBeenCalledWith("fs/readDirectory", { path: "/work/demo" });
    expect(request).toHaveBeenCalledWith("fs/watch", expect.objectContaining({ path: "/work/demo" }));
  });

  it("marks the selected file and reports an opened one", async () => {
    const { onOpen } = await mount("/work/demo/a.md");
    expect(host.querySelector(".tree-row.selected")?.getAttribute("data-path")).toBe("/work/demo/a.md");
    await click(host.querySelector("[data-path='/work/demo/notes.txt']"));
    expect(onOpen).toHaveBeenCalledWith("/work/demo/notes.txt");
  });

  it("opens a folder to show its children and closes it again", async () => {
    await mount();
    await click(host.querySelector("[title='/work/demo/src']"));
    expect(labels()).toContain("main.ts");
    expect(host.querySelector("[aria-label=src]")?.getAttribute("aria-expanded")).toBe("true");
    await click(host.querySelector("[title='/work/demo/src']"));
    expect(labels()).not.toContain("main.ts");
    expect(request).toHaveBeenCalledWith("fs/unwatch", expect.objectContaining({ watchId: expect.any(String) }));
  });

  it.fails("bug #5810: indents nested project files at inline start", async () => {
    host.dir = "rtl";
    await mount();
    await click(host.querySelector("[title='/work/demo/src']"));
    const child = host.querySelector<HTMLElement>("[data-path='/work/demo/src/main.ts']");
    expect(child).not.toBeNull();
    expect(child!.style.paddingInlineStart).toBe("36px");
  });

  it("shows a folder that cannot be read as an error note", async () => {
    request.mockImplementation(async () => { throw new Error("Operation not permitted (os error 1)"); });
    await mount();
    expect(host.querySelector(".tree-note.error")?.textContent).toContain("System Settings");
  });

  it("closes through the header button and re-reads through refresh", async () => {
    const { onClose } = await mount();
    const reads = () => request.mock.calls.filter(([method]) => method === "fs/readDirectory").length;
    const before = reads();
    await click(host.querySelector("[aria-label='Refresh the files']"));
    expect(reads()).toBe(before + 1);
    await click(host.querySelector("[aria-label='Hide the file tree']"));
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
