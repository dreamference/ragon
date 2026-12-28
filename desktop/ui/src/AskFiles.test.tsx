// @vitest-environment happy-dom
// Unit tests for AskFiles helpers, rendered states, and dialog interactions.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AskFiles, QUESTIONS_READ, questionsToRead, shownFiles } from "./AskFiles";
import type { FsReadDirectoryEntry } from "./protocol/v2/FsReadDirectoryEntry";
import type { Thread } from "./protocol/v2/Thread";
import { RpcClient } from "./rpc";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function makeThread(id: string, cwd: string, updatedAt: number, overrides: Partial<Thread> = {}): Thread {
  return {
    id, cwd, updatedAt, createdAt: updatedAt, recencyAt: null, ephemeral: false,
    environments: null, extra: null, sessionId: id, forkedFromId: null, parentThreadId: null,
    preview: "", section: null, sectionEnteredAt: null, projectId: null, historyMode: "paginated",
    modelProvider: "local", model: null, reasoningEffort: null, status: { type: "idle" },
    path: null, cliVersion: "0.1.0", originator: null, source: "appServer",
    canAcceptDirectInput: null, threadSource: null, agentNickname: null, agentRole: null,
    gitInfo: null, name: null, daybreakEnabled: null, turns: [], ...overrides,
  };
}

type OutgoingRpc = { id?: number; method?: string; params?: { path?: string } };

function makeClient(folders: Record<string, FsReadDirectoryEntry[] | "error">): RpcClient {
  const client: RpcClient = new RpcClient({
    async send(message: object): Promise<void> {
      const req = message as OutgoingRpc;
      if (req.id === undefined || req.method !== "fs/readDirectory") return;
      const hit = folders[req.params?.path ?? ""];
      if (hit === "error" || hit === undefined) client.receive({ id: req.id, error: { code: -1, message: "unreadable" } });
      else client.receive({ id: req.id, result: { entries: hit } });
    },
  });
  return client;
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe("AskFiles helpers", () => {
  it("filters hidden entries and directories and sorts visible filenames", () => {
    const entries = [
      { fileName: "zeta.txt", isFile: true },
      { fileName: ".incognito", isFile: true },
      { fileName: "subdir", isFile: false },
      { fileName: "alpha.md", isFile: true },
    ];
    expect(shownFiles(entries)).toEqual(["alpha.md", "zeta.txt"]);
  });

  it("keeps non-ephemeral threads with a folder, newest first, capped at QUESTIONS_READ", () => {
    const total = QUESTIONS_READ + 5;
    const many = Array.from({ length: total }, (_, idx) => makeThread(`q-${idx}`, `/workspace/ask/q-${idx}`, idx));
    const mixed = [...many, makeThread("temp", "/workspace/ask/q-temp", 999, { ephemeral: true }), makeThread("bare", "", 998)];
    const selected = questionsToRead(mixed);
    expect(selected).toHaveLength(QUESTIONS_READ);
    expect(selected[0]?.id).toBe(`q-${total - 1}`);
    expect(selected[QUESTIONS_READ - 1]?.id).toBe("q-5");
  });
});

describe("AskFiles component", () => {
  it("shows Reading while directory requests are pending and ignores late answers after unmount", async () => {
    const pendingIds: number[] = [];
    const client = new RpcClient({
      async send(message: object): Promise<void> {
        const req = message as OutgoingRpc;
        if (req.id !== undefined) pendingIds.push(req.id);
      },
    });
    act(() => root.render(<AskFiles client={client} questions={[makeThread("q-1", "/workspace/ask/q-1", 10)]} titleOf={(t) => t.id} onOpen={vi.fn()} onClose={vi.fn()} />));
    expect(host.querySelector(".empty")?.textContent).toBe("Reading…");
    act(() => root.unmount());
    await act(async () => {
      for (const id of pendingIds) client.receive({ id, result: { entries: [{ fileName: "late.md", isDirectory: false, isFile: true }] } });
    });
    expect(host.textContent).toBe("");
  });

  it("shows the empty state after a successful listing with no visible files", async () => {
    const client = makeClient({
      "/workspace/ask/q-hidden": [{ fileName: ".hidden", isDirectory: false, isFile: true }, { fileName: "dir", isDirectory: true, isFile: false }],
    });
    const questions = [makeThread("q-hidden", "/workspace/ask/q-hidden", 20)];
    await act(async () => root.render(<AskFiles client={client} questions={questions} titleOf={(t) => t.id} onOpen={vi.fn()} onClose={vi.fn()} />));
    expect(host.querySelector(".empty")?.textContent).toBe("No question has a file yet.");
  });

  it.each([false, true])("identifies an unreadable question instead of treating it as empty (#4817, other files %s)", async (otherFiles) => {
    const client = makeClient({
      "/workspace/ask/q-good": otherFiles ? [{ fileName: "report.md", isDirectory: false, isFile: true }] : [],
      "/workspace/ask/q-broken": "error",
    });
    const questions = [makeThread("q-good", "/workspace/ask/q-good", 20), makeThread("q-broken", "/workspace/ask/q-broken", 10, { name: "Unreadable question" })];
    await act(async () => root.render(<AskFiles client={client} questions={questions} titleOf={(t) => t.name ?? t.id} onOpen={vi.fn()} onClose={vi.fn()} />));
    expect(host.querySelector('[role="alert"]')?.textContent).toContain("Unreadable question");
    expect(host.textContent).not.toContain("No question has a file yet.");
    expect(Boolean(host.querySelector(".ask-file"))).toBe(otherFiles);
  });

  it("renders non-empty questions newest first with file kinds and wires open and close callbacks", async () => {
    const client = makeClient({
      "/workspace/ask/q-old": [{ fileName: "notes.txt", isDirectory: false, isFile: true }],
      "/workspace/ask/q-new/": [{ fileName: "chart.png", isDirectory: false, isFile: true }, { fileName: "report.md", isDirectory: false, isFile: true }],
      "/workspace/ask/q-empty": [],
    });
    const questions = [
      makeThread("q-old", "/workspace/ask/q-old", 10, { name: "Earlier topic" }),
      makeThread("q-new", "/workspace/ask/q-new/", 30, { name: "Latest topic" }),
      makeThread("q-empty", "/workspace/ask/q-empty", 20, { name: "Empty topic" }),
    ];
    const onOpen = vi.fn<(thread: string, path: string) => void>();
    const onClose = vi.fn<() => void>();
    await act(async () => root.render(<AskFiles client={client} questions={questions} titleOf={(t) => t.name ?? t.id} onOpen={onOpen} onClose={onClose} />));
    expect(Array.from(host.querySelectorAll("h3")).map((h) => h.textContent)).toEqual(["Latest topic", "Earlier topic"]);
    const buttons = Array.from(host.querySelectorAll<HTMLButtonElement>("button.ask-file"));
    expect(buttons.map((b) => `${b.querySelector(".ask-file-name")?.textContent}:${b.querySelector(".ask-file-kind")?.textContent}`)).toEqual(["chart.png:Image", "report.md:Document", "notes.txt:File"]);
    act(() => buttons[1]!.click());
    expect(onOpen).toHaveBeenCalledWith("q-new", "/workspace/ask/q-new/report.md");
    act(() => host.querySelector<HTMLElement>('[role="dialog"]')!.click());
    expect(onClose).not.toHaveBeenCalled();
    act(() => host.querySelector<HTMLButtonElement>('button[aria-label="Close"]')!.click());
    expect(onClose).toHaveBeenCalledTimes(1);
    act(() => host.querySelector<HTMLDivElement>(".dialog-backdrop")!.click());
    expect(onClose).toHaveBeenCalledTimes(2);
  });
});
