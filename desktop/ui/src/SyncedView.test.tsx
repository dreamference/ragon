// @vitest-environment happy-dom
// The "Other devices" dialog: lists threads other devices synced to the node's hub, grouped by
// device, opens a transcript, and offers Archive/Delete only to a page with control scope.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import vectors from "../../../ragon-rs/web/vectors/approval-scope.json";
import remote from "../../../ragon-rs/web/vectors/remote-approval.json";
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

  for (const action of ["Start", "Send"]) {
    it.fails(`keeps the message when the hub forgets a ${action} command (bug #6149)`, async () => {
      vi.useFakeTimers();
      try {
        const answered = globalThis.fetch;
        const device = { id: "laptop", name: "Laptop", kind: "sync", scope: "control", online: true, last_seen: NOW, projects: ["/work/proj"], models: [] };
        vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) => {
          const url = String(input);
          if (url === "/api/sync/status") return reply({ ...status("control"), devices: [device] });
          if (url.startsWith("/api/sync/live/")) return new Promise(() => {});
          if (url === "/api/sync/commands") {
            const ask = JSON.parse(String(init?.body));
            return reply({ command: { ...ask, id: 5, state: "queued" } });
          }
          if (url === "/api/sync/commands/5") {
            calls.push({ url, init });
            return Promise.resolve(new Response(JSON.stringify({ error: "command not found" }), { status: 404 }));
          }
          return answered(input, init);
        });
        await render("control");
        if (action === "Send") {
          await act(async () => { buttons("Fix the build")[0].click(); });
        }
        const field = host.querySelector<HTMLTextAreaElement>(action === "Start" ? ".synced-start textarea" : ".synced-composer textarea")!;
        const text = "Keep the complete message in the editor even when it takes more than sixty characters.";
        await act(async () => {
          Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, text);
          field.dispatchEvent(new Event("input", { bubbles: true }));
        });
        const button = buttons(action)[0];
        await act(async () => { button.click(); });
        await act(async () => { await vi.advanceTimersByTimeAsync(1500); });
        expect(calls.some(({ url }) => url === "/api/sync/commands/5")).toBe(true);
        expect(host.textContent).toContain("The hub no longer has this command");
        expect(field.value).toBe(text);
        expect(button.disabled).toBe(false);
      } finally {
        vi.useRealTimers();
      }
    });
  }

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

  /** Opens the thread with `request` waiting on its device, after the item it is about. */
  async function waiting(request: { id: number; method: string; params: Record<string, unknown> }, item: Record<string, unknown> = {}, over: Record<string, unknown> = {}, scope: "control" | "watch" = "control") {
    const live = {
      events: [{ seq: 1, message: { method: "item/started", params: { threadId: "t1", turnId: "u", item: { id: "i1", ...item } } } }, { seq: 2, message: request }],
      next: 3, reset: false, running: true, turn: "u", pending: [request], whole: [request.id], queued: [], owner: "laptop", owner_name: "Laptop", online: true, last_seen: 0, models: [], ...over,
    };
    const answered = globalThis.fetch;
    vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url === "/api/sync/live/t1?after=0&wait=0") return reply(live);
      if (url.startsWith("/api/sync/live/")) return new Promise(() => {});
      if (url === "/api/sync/commands") {
        calls.push({ url, init });
        return reply({ command: { id: 1, state: "done" } });
      }
      return answered(input, init);
    });
    await render(scope);
    await act(async () => { buttons("Fix the build")[0].click(); });
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 20)); });
  }
  const RUN = "item/commandExecution/requestApproval";
  const CHANGE = "item/fileChange/requestApproval";
  const files = { type: "fileChange", status: "inProgress", changes: [{ path: "src/a.ts", kind: { type: "update", move_path: "/srv/a.ts" }, diff: "" }] };
  const running = { type: "commandExecution", status: "inProgress", command: "ls" };
  const permissions = { network: { enabled: true }, fileSystem: { read: ["/srv/in"], write: ["/srv/out"] } };

  it.each([
    ["the folder", RUN, { command: "make", cwd: "/work/other" }, ["make", "/work/other"]],
    ["the host", RUN, { command: null, networkApprovalContext: { host: "files.example", protocol: "https" } }, ["files.example"]],
    ["the wider permissions", RUN, { command: "ls", additionalPermissions: permissions }, ["Network access", "/srv/in", "/srv/out"]],
    ["the granted folder and the files", CHANGE, { grantRoot: "/srv/shared", reason: "to share" }, ["/srv/shared", "src/a.ts", "/srv/a.ts", "to share"]],
  ])("shows %s of a waiting approval, and answers it", async (_name, method, params, words) => {
    await waiting({ id: 7, method, params: { threadId: "t1", turnId: "u", itemId: "i1", startedAtMs: 1, ...params } }, method === RUN ? running : files);
    for (const word of words) expect(host.querySelector(".approval")!.textContent).toContain(word);
    await act(async () => { buttons("Approve")[0].click(); });
    const body = calls.map((call) => String(call.init?.body ?? "")).find((text) => text.includes('"approve"'))!;
    expect(JSON.parse(body)).toEqual({ kind: "approve", thread: "t1", request: 7, decision: "accept", shown: true, seen: {
      method,
      params: { threadId: "t1", turnId: "u", itemId: "i1", startedAtMs: 1, ...params },
      item: method === CHANGE ? { changes: files.changes.map(({ path, kind }) => ({ path, kind })) } : (params as { command?: unknown }).command === null ? { command: "ls" } : null,
    } });
  });

  it.each([
    ["a field it does not know", RUN, { command: "ls", deviceAccess: ["usb"] }, running],
    ["a command it does not know", RUN, {}, {}],
    ["files it does not know", CHANGE, {}, {}],
  ])("sends the person to the device for %s", async (_name, method, params, item) => {
    await waiting({ id: 8, method, params: { threadId: "t1", turnId: "u", itemId: "i1", startedAtMs: 1, ...params } }, item);
    expect(host.querySelector(".approval")!.textContent).toContain("Answer this on Laptop.");
    expect(buttons("Approve")).toEqual([]);
    await act(async () => { buttons("Decline")[0].click(); });
    expect(calls.some((call) => String(call.init?.body ?? "").includes('"decline"'))).toBe(true);
  });

  const card = () => host.querySelector(".approval")!;
  const ids = { threadId: "t1", turnId: "u", itemId: "i1", startedAtMs: 1 };
  const changes = (...entries: unknown[]) => ({ type: "fileChange", status: "inProgress", changes: entries });
  const added = { path: "src/a.ts", kind: { type: "add" }, diff: "" };
  const sentAnswers = () => calls.filter((call) => call.url === "/api/sync/commands").map((call) => JSON.parse(String(call.init!.body)));
  /** The card offers no Approve, says where to answer, and still sends a refusal. */
  async function onlyDeclines(words: string, elsewhere = true) {
    expect(card().textContent).toContain(words);
    if (elsewhere) expect(card().textContent).toContain("Answer this on");
    expect(buttons("Approve")).toEqual([]);
    await act(async () => { buttons("Decline")[0].click(); });
    expect(sentAnswers()).toEqual([expect.objectContaining({ kind: "approve", decision: "decline" })]);
  }

  it("says what happens to each file of a waiting change", async () => {
    await waiting({ id: 7, method: CHANGE, params: ids }, changes(added, { path: "b.ts", kind: { type: "delete" }, diff: "" }, { path: "c.ts", kind: { type: "update", move_path: "/srv/c.ts" }, diff: "" }, { path: "d.ts", kind: { type: "update", move_path: null }, diff: "" }));
    for (const words of ["Create src/a.ts", "Delete b.ts", "Move c.ts to /srv/c.ts", "Change d.ts"]) expect(card().textContent).toContain(words);
    expect(buttons("Approve")).toHaveLength(1);
  });

  it.each([
    ["an operation it does not know", { path: "b.ts", kind: { type: "chmod" }, diff: "" }],
    ["no operation", { path: "b.ts", diff: "" }],
    ["an operation field it does not know", { path: "b.ts", kind: { type: "update", mode: "0777" }, diff: "" }],
    ["a new file that also moves", { path: "b.ts", kind: { type: "add", move_path: "/srv/b.ts" }, diff: "" }],
    ["no path", { kind: { type: "delete" }, diff: "" }],
  ])("does not approve a change where one file of two has %s", async (_name, entry) => {
    await waiting({ id: 7, method: CHANGE, params: ids }, changes(added, entry));
    await onlyDeclines("cannot show (files)");
  });

  it.each([
    ["a command", RUN, { command: "ls", availableDecisions: ["decline", "cancel"] }],
    ["a command with only a wider answer", RUN, { command: "ls", availableDecisions: ["acceptForSession"] }],
    ["a change", CHANGE, { availableDecisions: ["decline"] }],
  ])("does not approve %s whose request does not list it", async (_name, method, params) => {
    await waiting({ id: 7, method, params: { ...ids, ...params } }, method === RUN ? running : changes(added));
    await onlyDeclines("This request cannot be approved from here.");
  });

  it.each([["does not name the request", []], ["does not say", undefined]])("does not approve a request when the hub %s as one sent whole", async (_name, whole) => {
    await waiting({ id: 7, method: RUN, params: { ...ids, command: "ls" } }, { type: "commandExecution", status: "inProgress", command: "ls" }, { whole });
    expect(card().textContent).toContain("ls");
    await onlyDeclines("Laptop may not have sent all of this request.");
  });

  it("reads along with release 0.9.11.1 and leaves its approvals to the device", async () => {
    await waiting({ id: 7, method: RUN, params: ids }, {}, { whole: undefined, ...remote.recorded.hub_answer });
    expect(host.textContent).toContain("Cleaning up");
    expect(card().textContent).toContain("rm -rf build");
    await onlyDeclines("may not have sent all of this request.");
    expect(sentAnswers()[0]).toEqual({ ...remote.recorded.page_decline, thread: "t1" });
  });

  /** Opens the thread with the hub's answers given one after another: `next` is the hub's next answer. */
  async function following(request: Record<string, unknown>, first: unknown[], turn = "u1") {
    let give: (events: unknown[], pending?: unknown[]) => void = () => {};
    let seq = 1;
    const answered = globalThis.fetch;
    const live = (events: unknown[], pending: unknown[]) => ({
      events: events.map((message) => ({ seq: seq++, message })), next: seq, reset: false, running: true, turn: "u1", pending, whole: ["now", 7], queued: [], owner: "laptop", owner_name: "Laptop", online: true, last_seen: 0, models: [],
    });
    vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url === "/api/sync/live/t1?after=0&wait=0") return reply(live([{ method: "turn/started", params: { threadId: "t1", turn: { id: turn, items: [] } } }, ...first], [request]));
      if (url.startsWith("/api/sync/live/")) return new Promise((resolve) => { give = (events, pending = [request]) => resolve(reply(live(events, pending))); });
      if (url === "/api/sync/commands") {
        calls.push({ url, init });
        return reply({ command: { id: 1, state: "done" } });
      }
      return answered(input, init);
    });
    const drawn = () => new Promise((resolve) => setTimeout(resolve, 10));
    await render("control");
    await act(async () => { buttons("Fix the build")[0].click(); });
    await act(drawn);
    return {
      next: (events: unknown[], pending?: unknown[]) => act(async () => { give(events, pending); await drawn(); }),
      /** The same, with `then` run before the page draws the answer. */
      during: (events: unknown[], pending: unknown[] | undefined, then: () => void) => act(async () => { give(events, pending); await drawn(); then(); }),
    };
  }

  /** Why the card of a shared case offers no approval. */
  const why = (entry: object) => ({ over: "already over", unreadable: "did not say that this step is in progress" })[(entry as { state?: string }).state ?? ""] ?? "cannot show";
  const told = vectors.newest.filter(({ steps }) => !steps.some((step) => "snapshot" in step));
  it.each(told.map((entry) => [entry.name, entry] as const))("shows and answers the newest message of the item: %s", async (_name, { steps, request, files, command, approve, ...rest }) => {
    await following({ ...request, id: "now" }, [...steps, { ...request, id: "now" }]);
    for (const words of [...files, command]) expect(card().textContent).toContain(words);
    if (!approve) return onlyDeclines(why(rest), !("state" in rest));
    for (const other of ["Create a.ts", "Delete b.ts"]) if (!(files as string[]).includes(other)) expect(card().textContent).not.toContain(other);
    await act(async () => { buttons("Approve")[0].click(); });
    expect(sentAnswers()).toEqual([expect.objectContaining({ request: "now", decision: "accept", shown: true, seen: expect.objectContaining({ method: request.method, params: request.params }) })]);
  });

  // The request waits while the messages come: later news can only withdraw the approval.
  it.each(told.filter(({ steps }) => steps.length > 1).map((entry) => [entry.name, entry] as const))("follows the item while the request waits: %s", async (_name, { steps, request, waiting }) => {
    const [first, ...rest] = steps;
    const hub = await following({ ...request, id: "now" }, [first, { ...request, id: "now" }]);
    for (const message of rest) await hub.next([message]);
    if (!waiting) return expect(buttons("Approve")).toEqual([]);
    await act(async () => { buttons("Approve")[0].click(); });
    expect(sentAnswers()).toEqual([expect.objectContaining({ request: "now", decision: "accept" })]);
  });

  type Message = { id?: unknown; method?: string; params?: { threadId?: string } };
  /** What the thread's events tell of these messages: its own, and that a request is over when another thread's took its place. */
  const thread = (messages: readonly unknown[]) => (messages as Message[]).flatMap((message) =>
    message.params?.threadId === "t1" ? [message]
      : message.method && message.id === 7 ? [{ method: "serverRequest/resolved", params: { threadId: "t1", requestId: 7 } }] : []);
  const isRequest = (message: Message) => message.method !== undefined && message.id !== undefined;
  // A snapshot is not passed on: the device that answers holds the approval to it (ragon-rs/sync/tests/live.rs).
  const orders = vectors.orders.filter(({ before, after }) => ![...before, ...after].some((message) => "result" in message));

  describe.each(orders.map((entry) => [entry.name, entry] as const))("%s", (_name, order) => {
    const { before, files, approve, seen, after, passes, waits } = order as typeof order & { waits?: boolean };
    const request = { id: 7, method: seen.method, params: seen.params };
    const later = thread(after), newer = later.filter(isRequest).at(-1);
    const over = waits === false || (after.some((message) => (message as Message).method === "turn/completed"));
    const pending = newer ? [newer] : over ? [] : [request];
    const open = async () => {
      const hub = await following(request, thread(before), seen.params.turnId);
      for (const words of files) expect(card().textContent).toContain(words);
      expect(buttons("Approve")).toHaveLength(approve ? 1 : 0);
      return hub;
    };

    it("is answered with what the card shows", async () => {
      await open();
      if (!approve) return onlyDeclines(why(seen), !("state" in seen));
      await act(async () => { buttons("Approve")[0].click(); });
      expect(sentAnswers()).toEqual([{ kind: "approve", thread: "t1", request: 7, decision: "accept", shown: true, seen }]);
    });

    it("takes no press on a card from before the news", async () => {
      const hub = await open();
      if (!approve || !after.length) return;
      const button = buttons("Approve")[0];
      await hub.during(later, pending, () => button.click());
      expect(sentAnswers()).toEqual(passes ? [expect.objectContaining({ decision: "accept" })] : []);
    });

    it("is drawn again with the news", async () => {
      const hub = await open();
      if (!after.length) return;
      await hub.next(later, pending);
      if (over && !newer) expect(host.querySelector(".approval")).toBeNull();
      else if (!newer || (passes && !over)) expect(buttons("Approve")).toHaveLength(passes ? 1 : 0);
    });
  });

  it("approves nothing that the thread's events do not have", async () => {
    const { steps, request } = vectors.newest[1];
    await following({ ...request, id: "now" }, steps);
    expect(buttons("Approve")).toEqual([]);
    await act(async () => { buttons("Decline")[0].click(); });
    expect(sentAnswers()).toEqual([expect.objectContaining({ decision: "decline" })]);
  });

  it("answers for nothing that came and is not drawn yet", async () => {
    const [replaced, , , , , , , empty] = vectors.newest;
    for (const [index, news] of [[replaced.steps[1]], [empty.steps[1]], "another", "over"].entries()) {
      const request = { ...replaced.request, id: "now" };
      const other = { ...request, params: { ...request.params, grantRoot: "/srv" } };
      const hub = await following(request, [replaced.steps[0], request]);
      const button = buttons("Approve")[0];
      await hub.during(news === "another" ? [other] : news === "over" ? [] : (news as unknown[]), news === "another" ? [other] : news === "over" ? [] : [request], () => button.click());
      expect(sentAnswers(), String(index)).toEqual([]);
      act(() => root.unmount());
      root = createRoot(host);
    }
  });

  it("shows a waiting request to a page that may only watch, with no answers", async () => {
    await waiting({ id: 7, method: CHANGE, params: ids }, changes(added), {}, "watch");
    expect(card().textContent).toContain("Create src/a.ts");
    expect([...buttons("Approve"), ...buttons("Decline")]).toEqual([]);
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
