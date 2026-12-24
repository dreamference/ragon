// @vitest-environment happy-dom
// The "Other devices" dialog: lists threads other devices synced to the node's hub, grouped by
// device, opens a transcript, and offers Archive/Delete only to a page with control scope.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SyncedView } from "./SyncedView";
import type { SyncStatus, SyncedThread } from "./sync";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const NOW = Math.floor(Date.now() / 1000);

function thread(id: string, owner: string, title: string, extra: Partial<SyncedThread> = {}): SyncedThread {
  return { thread: id, owner, owner_name: owner.toUpperCase(), title, archived: false, cwd: "/work/proj", source: null, created: NOW - 100, updated: NOW - 60, fork_of: null, ...extra };
}

function status(scope: "control" | "watch"): SyncStatus {
  return { enabled: true, cursor: 1, this_device: "me", caller: { device: "me", agent: false, scope }, devices: [] };
}

const THREADS = [
  thread("t1", "laptop", "Fix the build"),
  thread("t2", "laptop", "Old chat", { archived: true }),
  thread("t3", "me", "My own chat"),
  thread("t4", "desk", "Write docs"),
];

let calls: { url: string; init?: RequestInit }[];
let host: HTMLDivElement;
let root: Root;

const reply = (body: unknown, ok = true) => Promise.resolve({ ok, status: ok ? 200 : 500, json: () => Promise.resolve(body) } as Response);

beforeEach(() => {
  calls = [];
  vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    calls.push({ url, init });
    // The change feed is a long poll: it never answers while the dialog is open.
    if (url.startsWith("/api/sync/manifest")) return new Promise(() => {});
    if (url === "/api/sync/status") return reply(status("control"));
    if (url === "/api/sync/threads") return reply({ cursor: 1, this_device: "me", threads: THREADS });
    if (url === "/api/sync/threads/t1") return reply({ thread: THREADS[0], items: [] });
    return reply({});
  });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function render(scope: "control" | "watch", over: { onClose?: () => void; notice?: (e: unknown) => void } = {}) {
  await act(async () => {
    root.render(<SyncedView status={status(scope)} onClose={over.onClose ?? (() => {})} onChanged={() => {}} notice={over.notice ?? (() => {})} />);
  });
  await act(async () => { await Promise.resolve(); });
}

const buttons = (label: string) => [...host.querySelectorAll("button")].filter((b) => b.textContent === label);

describe("SyncedView", () => {
  it("groups unarchived threads by their device and leaves this device's own out", async () => {
    await render("control");
    const heads = [...host.querySelectorAll("h3")].map((h) => h.textContent);
    expect(heads.sort()).toEqual(["On DESK", "On LAPTOP"]);
    expect(host.textContent).toContain("Fix the build");
    expect(host.textContent).toContain("Write docs");
    expect(host.textContent).not.toContain("Old chat");
    expect(host.textContent).not.toContain("My own chat");
  });

  it("shows archived threads only when asked", async () => {
    await render("control");
    const box = host.querySelector<HTMLInputElement>("input[type=checkbox]")!;
    await act(async () => { box.click(); });
    expect(host.textContent).toContain("Old chat");
    expect(host.textContent).not.toContain("Fix the build");
    expect(buttons("Unarchive").length).toBe(1);
  });

  it("offers Archive and Delete to a control page and none to a watch page", async () => {
    await render("control");
    expect(buttons("Archive").length).toBe(2);
    expect(buttons("Delete").length).toBe(2);
    act(() => root.unmount());
    root = createRoot(host);
    await render("watch");
    expect(buttons("Archive").length).toBe(0);
    expect(buttons("Delete").length).toBe(0);
    expect(host.textContent).toContain("may watch them, not answer or change them");
  });

  it("archives a thread through the hub", async () => {
    await render("control");
    await act(async () => { buttons("Archive")[0].click(); });
    const post = calls.find((c) => c.url.endsWith("/meta"))!;
    expect(post.url).toBe("/api/sync/threads/t1/meta");
    expect(JSON.parse(String(post.init?.body))).toEqual({ archived: true });
  });

  it("deletes only after the user confirms", async () => {
    await render("control");
    const confirm = vi.fn().mockReturnValueOnce(false).mockReturnValueOnce(true);
    vi.stubGlobal("confirm", confirm);
    window.confirm = confirm;
    await act(async () => { buttons("Delete")[0].click(); });
    expect(calls.some((c) => c.url.endsWith("/delete"))).toBe(false);
    await act(async () => { buttons("Delete")[0].click(); });
    expect(calls.some((c) => c.url === "/api/sync/threads/t1/delete")).toBe(true);
    expect(confirm.mock.calls[0][0]).toContain("on every device");
  });

  it("opens a transcript on click and closes it on the second click", async () => {
    await render("control");
    const title = buttons("Fix the build")[0];
    await act(async () => { title.click(); });
    expect(calls.some((c) => c.url === "/api/sync/threads/t1")).toBe(true);
    expect(title.getAttribute("aria-expanded")).toBe("true");
    await act(async () => { title.click(); });
    expect(title.getAttribute("aria-expanded")).toBe("false");
  });

  it("says once why Ragon stopped the turn it follows, also when the transcript has taken the turn over", async () => {
    const reason = "The turn was stopped: box sent nothing for 15 minutes. When it is back: ragon resume t1";
    const events = [
      { method: "turn/started", params: { threadId: "t1", turn: { id: "u" } } },
      { method: "warning", params: { threadId: "t1", message: reason } },
      { method: "turn/completed", params: { threadId: "t1", turn: { id: "u", status: "interrupted" } } },
    ].map((message, index) => ({ seq: index + 2, message }));
    const live = { events: [], next: 1, reset: false, running: true, turn: "u", pending: [], queued: [], owner: "laptop", owner_name: "Laptop", online: true, last_seen: 0, models: [] };
    const answered = globalThis.fetch;
    let ended = false;
    vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url === "/api/sync/threads/t1") return reply({ thread: THREADS[0], items: ended ? [{ kind: "turn", text: "Turn stopped (interrupted)" }] : [] });
      if (url === "/api/sync/live/t1?after=0&wait=0") return reply(live);
      if (url === "/api/sync/live/t1?after=1&wait=25") {
        ended = true;
        return reply({ ...live, events, next: 4, running: false, turn: null });
      }
      if (url.startsWith("/api/sync/live/")) return new Promise(() => {});
      return answered(input, init);
    });
    await render("control");
    await act(async () => { buttons("Fix the build")[0].click(); });
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 50)); });
    expect(host.textContent).toContain("Turn stopped (interrupted)");
    expect(host.textContent!.split(reason).length - 1).toBe(1);
  });

  it("tells the user so when no other device has synced a chat", async () => {
    vi.stubGlobal("fetch", (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.startsWith("/api/sync/manifest")) return new Promise(() => {});
      if (url === "/api/sync/threads") return reply({ cursor: 1, this_device: "me", threads: [] });
      return reply(status("control"));
    });
    await render("control");
    expect(host.textContent).toContain("No chats from other devices yet.");
  });

  it("reports a failed thread list through notice and shows the empty state", async () => {
    vi.stubGlobal("fetch", (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.startsWith("/api/sync/manifest")) return new Promise(() => {});
      if (url === "/api/sync/threads") return reply({ error: "boom" }, false);
      return reply(status("control"));
    });
    const notice = vi.fn();
    await render("control", { notice });
    expect(notice).toHaveBeenCalled();
    expect(host.textContent).toContain("No chats from other devices yet.");
  });

  it("closes from the backdrop and the Close button but not from a click inside", async () => {
    const onClose = vi.fn();
    await render("control", { onClose });
    await act(async () => { host.querySelector<HTMLElement>("section.dialog")!.click(); });
    expect(onClose).not.toHaveBeenCalled();
    await act(async () => { host.querySelector<HTMLElement>("button[aria-label=Close]")!.click(); });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
