// @vitest-environment happy-dom
// Unit tests for MessageBoardView states, board title fallback, channel filter, reload, and dialog callbacks.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Board } from "./bridge";
import { postTime } from "./board";
import { MessageBoardView } from "./MessageBoardView";
import type { Thread } from "./protocol/v2/Thread";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function makeThread(id: string, name: string | null, preview: string): Thread {
  return {
    id, environments: null, extra: null, sessionId: id, forkedFromId: null, parentThreadId: null,
    preview, ephemeral: false, section: null, sectionEnteredAt: null, projectId: null,
    historyMode: "paginated", modelProvider: "local", model: null, reasoningEffort: null,
    createdAt: 1_792_000_000, updatedAt: 1_792_000_000, recencyAt: null, status: { type: "idle" },
    path: null, cwd: "/workspace/app", cliVersion: "0.9.11", originator: null, source: "cli",
    canAcceptDirectInput: null, threadSource: null, agentNickname: null, agentRole: null,
    gitInfo: null, name, daybreakEnabled: null, turns: [],
  };
}

const sampleBoards: Board[] = [
  {
    board: "thread-named-0001",
    channels: [{ name: "retry", author: "/root/worker-1", posts: 2 }, { name: "docs", author: "/root/worker-2", posts: 1 }],
    posts: [
      { id: "p1", root: "p1", channel: "retry", author: "/root/worker-1", at: 1_792_000_010, text: "Check **retry** loop" },
      { id: "r1", root: "p1", channel: "retry", author: "/root/worker-2", at: 1_792_000_030, text: "Patch verified" },
      { id: "p2", root: "p2", channel: "docs", author: "/root/worker-2", at: 1_792_000_020, text: "Draft notes" },
    ],
  },
  {
    board: "thread-preview-02",
    channels: [{ name: "lint", author: "/root/worker-3", posts: 1 }],
    posts: [{ id: "p3", root: "p3", channel: "lint", author: "/root/worker-3", at: 1_792_000_040, text: "Clean pass" }],
  },
  { board: "orphan9900112233", channels: [], posts: [{ id: "p4", root: "p4", channel: "ops", author: "/root/worker-4", at: 1_792_000_050, text: "Standalone" }] },
];

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  window.ragonWindowType = "electron";
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
});

const buttonByText = (text: string): HTMLButtonElement => {
  const found = Array.from(host.querySelectorAll("button")).find((btn) => btn.textContent?.trim() === text);
  if (!found) throw new Error(`Button not found: ${text}`);
  return found;
};

describe("MessageBoardView", () => {
  it("shows loading while pending, then renders empty state or reports read errors via notice", async () => {
    let resolvePending: (value: Board[]) => void = () => {};
    const sent: unknown[] = [];
    window.electronBridge = { sendMessageFromView: (msg: unknown) => new Promise<Board[]>((res) => { sent.push(msg); resolvePending = res; }) };
    const notice = vi.fn();
    act(() => root.render(<MessageBoardView sqliteHome="/var/lib/sqlite" threads={{}} onOpen={vi.fn()} onClose={vi.fn()} notice={notice} />));
    expect(sent).toEqual([{ type: "board/read", sqliteHome: "/var/lib/sqlite" }]);
    expect(host.querySelector(".empty")?.textContent).toBe("Reading…");
    await act(async () => resolvePending([]));
    expect(host.querySelector(".empty")?.textContent).toBe("Nothing has been posted yet.");
    const boom = new Error("sqlite locked");
    window.electronBridge = { sendMessageFromView: () => Promise.reject(boom) };
    await act(async () => root.render(<MessageBoardView key="err" sqliteHome={null} threads={{}} onOpen={vi.fn()} onClose={vi.fn()} notice={notice} />));
    expect(notice).toHaveBeenCalledWith(boom);
    expect(host.querySelector(".empty")?.textContent).toBe("Nothing has been posted yet.");
  });

  it("formats board names, filters channels, switches boards, reloads, and invokes open/close callbacks", async () => {
    let currentBoards: Board[] = sampleBoards;
    const sendMessageFromView = vi.fn(async () => currentBoards);
    window.electronBridge = { sendMessageFromView };
    const threads: Record<string, Thread> = {
      "thread-named-0001": makeThread("thread-named-0001", "Parser cleanup", "Initial prompt"),
      "thread-preview-02": makeThread("thread-preview-02", null, "Split token stream"),
    };
    const onOpen = vi.fn();
    const onClose = vi.fn();
    await act(async () => root.render(<MessageBoardView sqliteHome={null} threads={threads} onOpen={onOpen} onClose={onClose} notice={vi.fn()} />));

    const boardBtns = Array.from(host.querySelectorAll<HTMLButtonElement>("button.board-name"));
    expect(boardBtns.map((b) => b.textContent)).toEqual(["Parser cleanup", "Split token stream", "Agents orphan99"]);
    expect(boardBtns[0]?.classList.contains("selected")).toBe(true);
    expect(host.querySelectorAll(".board-post")).toHaveLength(3);
    expect(host.querySelectorAll(".board-post.reply")).toHaveLength(1);
    expect(host.querySelector(".board-meta")?.textContent).toContain(`/root/worker-1 in #retry · ${postTime(1_792_000_010)}`);
    expect(host.querySelector(".markdown")?.innerHTML).toContain("<strong>retry</strong>");

    act(() => buttonByText("# docs 1").click());
    expect(buttonByText("# docs 1").classList.contains("selected")).toBe(true);
    expect(host.querySelectorAll(".board-post")).toHaveLength(1);
    act(() => buttonByText("# docs 1").click());
    expect(host.querySelectorAll(".board-post")).toHaveLength(3);
    act(() => buttonByText("Open the chat").click());
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onOpen).toHaveBeenCalledWith("thread-named-0001");

    act(() => { buttonByText("# docs 1").click(); buttonByText("Split token stream").click(); });
    expect(host.querySelectorAll(".board-post")).toHaveLength(1);
    act(() => buttonByText("Agents orphan99").click());
    expect(Array.from(host.querySelectorAll("button")).some((b) => b.textContent === "Open the chat")).toBe(false);
    currentBoards = [...sampleBoards.slice(0, 2), { ...sampleBoards[2]!, posts: [...sampleBoards[2]!.posts, { id: "p5", root: "p5", channel: "ops", author: "/root/worker-4", at: 1_792_000_060, text: "Refreshed item" }] }];
    await act(async () => buttonByText("Read again").click());
    expect(sendMessageFromView).toHaveBeenCalledTimes(2);
    expect(host.querySelectorAll(".board-post")).toHaveLength(2);

    act(() => host.querySelector<HTMLElement>("section.dialog.board")!.click());
    expect(onClose).toHaveBeenCalledTimes(1);
    act(() => { host.querySelector<HTMLButtonElement>('button[aria-label="Close"]')!.click(); host.querySelector<HTMLElement>(".dialog-backdrop")!.click(); });
    expect(onClose).toHaveBeenCalledTimes(3);
  });
});
