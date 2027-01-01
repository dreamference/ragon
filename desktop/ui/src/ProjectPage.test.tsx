// @vitest-environment happy-dom
// Unit tests for ProjectPage: knowledgeReach, rendered states and interaction callbacks.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as bridge from "./bridge";
import { ProjectPage, knowledgeReach } from "./ProjectPage";
import type { KnowledgeFile } from "./projects";
import type { Project } from "./protocol/v2/Project";
import type { Thread } from "./protocol/v2/Thread";

vi.mock("./bridge", async (importOriginal) => {
  const original = await importOriginal<typeof import("./bridge")>();
  return {
    ...original,
    knowledge: { available: vi.fn(), list: vi.fn(), add: vi.fn(), remove: vi.fn() },
    docs: { ...original.docs, status: vi.fn() },
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const counts = (indexed: number, pending: number): Pick<bridge.DocsCollection, "counts"> => ({
  counts: { documents: indexed + pending, indexed, pending, failed: 0, duplicates: 0, skipped: 0, chunks: 0, embedded: 0, needs_ocr_pages: 0, needs_ocr_documents: 0 },
});
const project = (metadata: Record<string, string> = {}): Project =>
  ({ id: "p1", name: "Alpha", roots: [], metadata, position: 0, createdAt: 0, updatedAt: 0, recencyAt: null }) as Project;
const file = (name: string, size: number): KnowledgeFile => ({ name, path: `/data/${name}`, size });
const thread = (id: string): Thread => ({ id }) as Thread;

let host: HTMLDivElement;
let root: Root;
const callbacks = { docsSearchAvailable: vi.fn<() => Promise<boolean>>(), onOpen: vi.fn(), onEdit: vi.fn(), onLeave: vi.fn(), notice: vi.fn() };

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  callbacks.docsSearchAvailable.mockResolvedValue(true);
  vi.mocked(bridge.knowledge.available).mockReturnValue(true);
  vi.mocked(bridge.knowledge.list).mockResolvedValue([]);
  vi.mocked(bridge.docs.status).mockResolvedValue({ collections: [], runtime_missing: null });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

async function render(p: Project = project(), questions: Thread[] = [], knowledgeChanges = 0): Promise<void> {
  await act(async () => {
    root.render(<ProjectPage project={p} questions={questions} title={(t) => `Question ${t.id}`} knowledgeChanges={knowledgeChanges} {...callbacks} />);
  });
}
const button = (label: string): HTMLButtonElement => {
  const found = Array.from(host.querySelectorAll("button")).find((b) => b.textContent?.includes(label));
  if (!found) throw new Error(`no button ${label}`);
  return found;
};

describe("knowledgeReach", () => {
  it("covers every state", () => {
    expect(knowledgeReach(0, counts(1, 0))).toBe("none");
    expect(knowledgeReach(2, null)).toBe("files");
    expect(knowledgeReach(2, counts(3, 0))).toBe("searchable");
    expect(knowledgeReach(2, counts(3, 1))).toBe("indexing");
    expect(knowledgeReach(2, counts(0, 0))).toBe("indexing");
  });
});

describe("ProjectPage", () => {
  it("shows empty states", async () => {
    await render();
    expect(host.querySelector("h1")?.textContent).toBe("Alpha");
    expect(host.textContent).toContain("None yet: Edit project");
    expect(host.textContent).toContain("No files yet.");
    expect(host.textContent).toContain("None yet: write the first below.");
    expect(host.querySelector(".knowledge-reach")).toBeNull();
  });

  it("shows instructions, files with sizes, and the reach note", async () => {
    vi.mocked(bridge.knowledge.list).mockResolvedValue([file("a.txt", 12), file("b.txt", 2048)]);
    await render(project({ "ragon.instructions": "  Be brief.  " }));
    expect(host.querySelector(".project-instructions-text")?.textContent).toBe("Be brief.");
    const names = Array.from(host.querySelectorAll(".project-files li")).map((li) => li.textContent);
    expect(names[0]).toContain("12 B");
    expect(names[1]).toContain("2 KB");
    expect(host.querySelector(".knowledge-reach")?.textContent).toContain("reads these files whole");
  });

  it("hides the add button outside the desktop app", async () => {
    vi.mocked(bridge.knowledge.available).mockReturnValue(false);
    await render();
    expect(host.querySelector(".project-add-files")).toBeNull();
    expect(bridge.knowledge.list).not.toHaveBeenCalled();
  });

  it("fires the callbacks and lists questions", async () => {
    await render(project(), [thread("t1")]);
    await act(async () => button("Edit project").click());
    await act(async () => button("Ask outside it").click());
    await act(async () => button("Question t1").click());
    expect(callbacks.onEdit).toHaveBeenCalledOnce();
    expect(callbacks.onLeave).toHaveBeenCalledOnce();
    expect(callbacks.onOpen).toHaveBeenCalledWith("t1");
  });

  it("adds files, then re-reads the index status", async () => {
    vi.mocked(bridge.knowledge.add).mockResolvedValue([file("c.txt", 5)]);
    await render();
    await act(async () => button("Add files").click());
    expect(host.textContent).toContain("c.txt");
    const before = vi.mocked(bridge.docs.status).mock.calls.length;
    await act(async () => { vi.advanceTimersByTime(1500); });
    expect(vi.mocked(bridge.docs.status).mock.calls.length).toBe(before + 1);
  });

  it("reads its files and the index status again after a change made in the dialog", async () => {
    const collection = (indexed: number, pending: number) =>
      ({ collections: [{ name: "project-p1", ...counts(indexed, pending) }], runtime_missing: null }) as unknown as Awaited<ReturnType<typeof bridge.docs.status>>;
    vi.mocked(bridge.knowledge.list).mockResolvedValue([file("a.txt", 5), file("b.txt", 5)]);
    vi.mocked(bridge.docs.status).mockResolvedValue(collection(2, 0));
    await render();
    vi.mocked(bridge.knowledge.list).mockResolvedValue([file("b.txt", 5)]);
    vi.mocked(bridge.docs.status).mockResolvedValue(collection(1, 1));
    await render(project(), [], 1);
    expect(Array.from(host.querySelectorAll(".project-files li"), (li) => li.textContent)).toEqual(["b.txt5 B"]);
    expect(host.querySelector(".knowledge-reach")?.textContent).toContain("Being indexed");
    vi.mocked(bridge.docs.status).mockResolvedValue(collection(1, 0));
    await act(async () => { vi.advanceTimersByTime(1500); });
    expect(host.querySelector(".knowledge-reach")?.textContent).toContain("searches these files");
  });

  it("says the files are searched once an index run longer than the first reading has ended (bug #6658)", async () => {
    const collection = (indexed: number, pending: number) =>
      ({ collections: [{ name: "project-p1", ...counts(indexed, pending) }], runtime_missing: null }) as unknown as Awaited<ReturnType<typeof bridge.docs.status>>;
    let ends = Infinity;
    vi.mocked(bridge.docs.status).mockImplementation(async () => (Date.now() < ends ? collection(0, 1) : collection(1, 0)));
    vi.mocked(bridge.knowledge.add).mockResolvedValue([file("c.md", 5)]);
    await render();
    ends = Date.now() + 11_000;
    await act(async () => button("Add files").click());
    for (let second = 0; second < 15; second++) await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(host.querySelector(".knowledge-reach")?.textContent).toContain("searches these files");
    // Once it is indexed nothing is left to wait for, and the page stops asking.
    const asked = vi.mocked(bridge.docs.status).mock.calls.length;
    await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
    expect(vi.mocked(bridge.docs.status).mock.calls.length).toBe(asked);
  });

  it("asks for a restart when the first project collection is indexed but the app-server has no search tool (bug #7172)", async () => {
    vi.mocked(bridge.knowledge.list).mockResolvedValue([file("first.md", 20)]);
    vi.mocked(bridge.docs.status).mockResolvedValue({
      collections: [{ name: "project-p1", ...counts(1, 0) }],
      runtime_missing: null,
    } as Awaited<ReturnType<typeof bridge.docs.status>>);
    callbacks.docsSearchAvailable.mockResolvedValue(false);
    await render();
    expect(host.querySelector(".knowledge-reach")?.textContent).toContain("Restart Ragon to search these files");
  });

  describe("where the files are saved and the index is not (bug #7167)", () => {
    const reach = () => host.querySelector(".knowledge-reach")?.textContent ?? "";
    const failed = { ...counts(0, 0), name: "project-p1", last_status: "failed: no space left on device", last_run: 1 };
    const LINUX_ONLY = "The local file index (ragon-docs) is available on Linux only.";

    it("keeps the saved file on the page (D05)", async () => {
      vi.mocked(bridge.docs.status).mockResolvedValue({ collections: [failed], runtime_missing: null } as unknown as Awaited<ReturnType<typeof bridge.docs.status>>);
      vi.mocked(bridge.knowledge.list).mockResolvedValue([file("a.txt", 5)]);
      await render();
      expect(Array.from(host.querySelectorAll(".project-files li"), (li) => li.textContent)).toEqual(["a.txt5 B"]);
      expect(reach()).not.toContain("searches these files");
    });

    // It says "Being indexed for search", for good.
    it.fails("says that the index failed, and why (D05)", async () => {
      vi.mocked(bridge.docs.status).mockResolvedValue({ collections: [failed], runtime_missing: null } as unknown as Awaited<ReturnType<typeof bridge.docs.status>>);
      vi.mocked(bridge.knowledge.list).mockResolvedValue([file("a.txt", 5)]);
      await render();
      expect(host.textContent).toContain("no space left on device");
    });

    it("offers the reading of the files on a computer that has no index (D15)", async () => {
      // What `ragon docs status` answers on a Mac and on Windows (ragon-rs/src/docs_index.rs).
      vi.mocked(bridge.docs.status).mockRejectedValue(new Error(LINUX_ONLY));
      vi.mocked(bridge.knowledge.list).mockResolvedValue([file("a.txt", 5)]);
      await render();
      expect(reach()).toContain("reads these files whole");
    });

    // It says "search over them needs the local file index: Settings › Your documents", which no Mac or Windows computer can have.
    it.fails("says there that the search is for Linux, and sends nobody to set it up (D15)", async () => {
      vi.mocked(bridge.docs.status).mockRejectedValue(new Error(LINUX_ONLY));
      vi.mocked(bridge.knowledge.list).mockResolvedValue([file("a.txt", 5)]);
      await render();
      expect({ linux: /Linux/.test(reach()), setup: /needs the local file index|Settings/.test(reach()) }).toEqual({ linux: true, setup: false });
    });
  });

  it("reports a failed add through notice", async () => {
    const failure = new Error("denied");
    vi.mocked(bridge.knowledge.add).mockRejectedValue(failure);
    await render();
    await act(async () => button("Add files").click());
    expect(callbacks.notice).toHaveBeenCalledWith(failure);
  });
});
