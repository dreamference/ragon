// @vitest-environment happy-dom
// The approval cards of the whole window: a request comes from the app-server, and the card shows all
// it asks for. One request for each field, so a field left out of the card fails here.
import { act } from "react";
import { flushSync } from "react-dom";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// App.tsx reads the kind of window once, when it is loaded.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
});
import vectors from "../../../ragon-rs/web/vectors/approval-scope.json";
import { App } from "./App";
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const RUN = "item/commandExecution/requestApproval";
const CHANGE = "item/fileChange/requestApproval";
const FOLDER = "/scratch/project";
const ids = { threadId: "thread-1", turnId: "turn-1", itemId: "i1", startedAtMs: 1 };
const THREAD = {
  id: "thread-1", preview: "", cwd: FOLDER, createdAt: 1, updatedAt: 1, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};

let host: HTMLDivElement;
let root: Root;
let sent: { id?: unknown; method?: string; result?: unknown }[];
/** What the server says a thread holds, when the window reads it again. */
let snapshot: unknown[];

const arrive = (payload: unknown) => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
const receive = (payload: unknown) => act(async () => {
  arrive(payload);
  await new Promise((resolve) => setTimeout(resolve, 0));
});

/** The window with one task running: its agent has started the change `i1` and the command `c1`. */
async function openTask(features: Record<string, unknown> = {}, folderViews: Record<string, string> = {}, main: Record<string, unknown> = {}) {
  const answers: Record<string, unknown> = {
    "config/read": { config: { features } },
    "thread/start": { thread: THREAD },
    "turn/start": { turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
    "thread/list": { data: [], nextCursor: null },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] },
    "fs/readDirectory": { entries: [] },
  };
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown }) => {
      if (message.type in main) return main[message.type];
      if (message.type === "account/state") return ACCOUNT_FREE_NODE;
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: FOLDER };
      if (message.type === "prefs/read") return { welcomed: true, folderViews };
      if (message.type === "desk/undo-list") return [];
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type !== "work/send") return null;
      const request = message.message as { id?: number; method?: string };
      sent.push(request);
      if (request.id !== undefined && request.method) {
        if (request.method === "thread/read") answers["thread/read"] = { thread: { ...THREAD, turns: [{ id: "turn-1", items: snapshot, status: "inProgress", error: null }] } };
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id: request.id, result: answers[request.method!] ?? {} } } })));
      }
      return undefined;
    },
  } as unknown as typeof window.electronBridge;
  await act(async () => root.render(<App />));
  const textarea = await vi.waitFor(() => {
    const found = host.querySelector<HTMLTextAreaElement>(".composer textarea");
    expect(found).not.toBeNull();
    expect(host.textContent).toContain("project");
    return found!;
  });
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, "a task");
    textarea.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => host.querySelector<HTMLButtonElement>('.composer button[aria-label="Send"]')!.click());
  await vi.waitFor(() => expect(sent.some((message) => message.method === "turn/start")).toBe(true));
  await receive({ method: "turn/started", params: { threadId: "thread-1", turn: { id: "turn-1", items: [], status: "inProgress", error: null } } });
  await receive({ method: "item/started", params: { ...ids, item: { type: "fileChange", id: "i1", status: "inProgress", changes: [{ path: "src/a.ts", kind: { type: "add" }, diff: "" }] } } });
  await receive({ method: "item/started", params: { ...ids, item: { type: "commandExecution", id: "c1", status: "inProgress", command: "ls" } } });
}
/** What a request of this method names: the item of its kind. */
const about = (method: string) => (method === RUN ? { ...ids, itemId: "c1" } : ids);

const card = () => host.querySelector(".approval")!;
const labels = () => [...card().querySelectorAll(".buttons button")].map((button) => button.textContent);
const press = (label: string) => act(async () => [...card().querySelectorAll<HTMLButtonElement>(".buttons button")].find((button) => button.textContent === label)!.click());
const key = (name: string) => act(async () => {
  host.querySelector(".composer textarea")!.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true }));
});
const answerOf = (id: unknown) => sent.find((message) => message.id === id && !message.method);

beforeEach(() => {
  sent = [];
  snapshot = [];
  localStorage.clear();
  window.history.replaceState(null, "", "#work");
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  vi.unstubAllGlobals();
});

const permissions = { network: { enabled: true }, fileSystem: { read: ["/srv/in"], write: ["/srv/out"], entries: [{ path: { type: "special", value: { kind: "root" } }, access: "read" }] } };
const FIELDS: [string, string, Record<string, unknown>, string[]][] = [
  ["the command and its folder", RUN, { command: "make all", cwd: "/scratch/other" }, ["make all", "/scratch/other"]],
  ["the host", RUN, { command: null, networkApprovalContext: { host: "files.example", protocol: "https" } }, ["files.example"]],
  ["the wider permissions", RUN, { command: "ls", additionalPermissions: permissions }, ["Network access", "/srv/in", "/srv/out", "the whole disk"]],
  ["the granted folder and the files", CHANGE, { grantRoot: "/srv/shared" }, ["/srv/shared", "Create src/a.ts"]],
  ["the folder of a permission request", "item/permissions/requestApproval", { cwd: "/scratch/other", environmentId: null, reason: "to save", permissions }, ["/scratch/other", "to save", "/srv/in", "/srv/out", "Network access"]],
  ["an older command request", "execCommandApproval", { command: ["make"], cwd: "/scratch/other", reason: "to build" }, ["make", "/scratch/other", "to build"]],
  ["an older change request", "applyPatchApproval", { fileChanges: { "b.ts": { type: "delete", content: "" } }, grantRoot: "/srv/shared", reason: "to tidy" }, ["Delete b.ts", "/srv/shared", "to tidy"]],
];

it("bug #6505: a command waiting for approval is not rendered as Running", async () => {
  await openTask();
  const status = () => host.querySelector(".steps-toggle span")?.textContent;
  expect(status()).toBe("Running");
  await receive({ id: 501, method: RUN, params: { ...about(RUN), command: "ls", cwd: FOLDER } });
  expect(card().textContent).toContain("Run this command?");
  expect(status()).toBe("Waiting for approval");
  await receive({ method: "serverRequest/resolved", params: { threadId: ids.threadId, requestId: 501 } });
  expect(status()).toBe("Running");
});

describe("the approval card", () => {
  it("shows every field of a request and takes the answer", async () => {
    await openTask();
    for (const [name, method, params, words] of FIELDS) {
      await receive({ id: name, method, params: { ...(method.startsWith("item/") ? about(method) : { conversationId: "thread-1", callId: "i1", threadId: undefined }), ...params } });
      for (const word of words) expect(card().textContent, name).toContain(word);
      expect(labels().some((label) => /^(Allow once|Grant for this turn)$/.test(label ?? "")), name).toBe(true);
      await press(labels().find((label) => /^(Allow once|Grant for this turn)$/.test(label ?? ""))!);
      expect(answerOf(name), name).toBeDefined();
      expect(host.querySelector(".approval"), name).toBeNull();
    }
    await receive({ id: "no", method: RUN, params: { ...about(RUN), command: "ls" } });
    await press("Deny");
    expect(answerOf("no")!.result).toEqual({ decision: "decline" });
  });

  it("offers no approval, by button or by key, for what it cannot show", async () => {
    await openTask();
    for (const [id, method, params, field] of [
      ["one", RUN, { command: "ls", deviceAccess: ["usb"] }, "deviceAccess"],
      ["two", CHANGE, { grantHome: true }, "grantHome"],
      ["three", CHANGE, { itemId: "another" }, "files"],
      ["four", "item/permissions/requestApproval", { permissions: { clipboard: true } }, "permissions.clipboard"],
      ["five", RUN, { command: "ls", deviceAccess: ["usb"], availableDecisions: ["accept"] }, "deviceAccess"],
    ] as [string, string, Record<string, unknown>, string][]) {
      await receive({ id, method, params: { ...about(method), ...params } });
      expect(card().textContent, id).toContain(`cannot show (${field})`);
      expect(labels().filter((label) => /allow|grant/i.test(label ?? "")), id).toEqual([]);
      await key("Enter");
      expect(answerOf(id), id).toBeUndefined();
      await press("Deny");
      expect(answerOf(id), id).toBeDefined();
    }
  });

  it("approves by key what it shows whole", async () => {
    await openTask();
    await receive({ id: "key", method: RUN, params: { ...about(RUN), command: "ls", cwd: "/scratch/other" } });
    await key("Enter");
    expect(answerOf("key")!.result).toEqual({ decision: "accept" });
  });

  describe("a key in an empty text box of the review pane (bug #6704)", () => {
    const GIT = {
      "editors/list": [],
      "git/missing": null,
      "git/repos": [FOLDER],
      "git/status": { root: FOLDER, branch: "main", head: "9f2c4a7", upstream: null, ahead: 0, behind: 0, files: [{ path: "a.txt", staged: ".", unstaged: "M", from: null }] },
      "git/diff": { scope: "unstaged", diff: "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new", against: null },
    };
    const BOXES: [string, () => HTMLTextAreaElement | null][] = [
      ["comment", () => host.querySelector(".comment-draft textarea")],
      ["commit message", () => host.querySelector('textarea[aria-label="Commit message"]')],
    ];

    it.fails.each(BOXES.flatMap(([name, box]) => ["Enter", "Escape"].map((pressed) => [pressed, name, box] as const)))("%s in the empty %s box answers no approval", async (pressed, name, box) => {
      await openTask({}, {}, GIT);
      await act(async () => host.querySelector<HTMLButtonElement>('button[aria-label="Review"]')!.click());
      await vi.waitFor(() => expect(host.querySelector(".add-comment")).not.toBeNull());
      if (name === "comment") await act(async () => host.querySelector<HTMLButtonElement>(".add-comment")!.click());
      await receive({ id: "typing", method: RUN, params: { ...about(RUN), command: "ls" } });
      expect(card().textContent).toContain("Run this command?");
      const field = box()!;
      field.focus();
      expect(document.activeElement).toBe(field);
      expect(field.value).toBe("");
      // For a key the user presses, React renders between its own listener and the window's: the box Escape closes is gone by then.
      const render = () => flushSync(() => undefined);
      document.addEventListener("keydown", render, { once: true });
      await act(async () => { field.dispatchEvent(new KeyboardEvent("keydown", { key: pressed, bubbles: true, cancelable: true })); });
      expect(answerOf("typing")).toBeUndefined();
      // The composer, with nothing typed, still takes the key.
      await key(pressed);
      expect(answerOf("typing")!.result).toEqual({ decision: pressed === "Enter" ? "accept" : "decline" });
    });
  });

  const started = (id: string, changes: unknown) => receive({ method: "item/started", params: { ...ids, item: { type: "fileChange", id, status: "inProgress", changes } } });
  const approving = () => labels().filter((label) => /allow|grant/i.test(label ?? "") && !/don.t/i.test(label ?? ""));
  /** The card offers no approval and the key gives none; its refusal goes out. */
  async function onlyRefuses(id: string | number, refusal: string) {
    expect(approving(), String(id)).toEqual([]);
    await key("Enter");
    expect(answerOf(id), String(id)).toBeUndefined();
    await press(refusal);
    expect(answerOf(id), String(id)).toBeDefined();
    expect(JSON.stringify(answerOf(id)!.result), String(id)).not.toMatch(/accept|approved/);
  }
  /** The card of a request whose turn is over: its refusal sends nothing, and the card goes. */
  async function onlyCloses(id: string | number) {
    expect(approving(), String(id)).toEqual([]);
    await press("Deny");
    expect(answerOf(id), String(id)).toBeUndefined();
    expect(host.querySelector(".approval"), String(id)).toBeNull();
  }
  const ends = (messages: readonly unknown[]) => messages.some((message) => (message as { method?: string }).method === "turn/completed");
  const KNOWN = { path: "src/a.ts", kind: { type: "add" }, diff: "" };
  const VIEWS: [string, Record<string, unknown>, Record<string, string>, string][] = [
    ["developer", {}, {}, "Deny"],
    ["plain", { desk_work: true }, { [FOLDER]: "files" }, "Don't allow"],
  ];

  it.each(VIEWS)("the %s card gives no approval for a change with one operation it cannot read", async (_name, features, views) => {
    await openTask(features, views);
    for (const [index, change] of [
      { path: "b.ts", kind: { type: "chmod" }, diff: "" }, { path: "b.ts", kind: { type: "constructor" }, diff: "" },
      { path: "b.ts", kind: { type: "update", mode: "0777" }, diff: "" }, { path: "", kind: { type: "delete" }, diff: "" },
    ].entries()) {
      const id = `mixed-${index}`;
      await started(id, [KNOWN, change]);
      await receive({ id, method: CHANGE, params: { ...ids, itemId: id } });
      expect(card().textContent, id).toContain("cannot show (files)");
      await onlyRefuses(id, "Deny");
    }
  });

  it.each(VIEWS)("the %s card and the key give only an answer the request lists", async (_name, features, views, deny) => {
    await openTask(features, views);
    for (const [id, method, list, refusal] of [
      ["run", RUN, ["decline", "cancel"], deny],
      ["change", CHANGE, ["decline"], deny],
      ["none", CHANGE, [], "Deny"],
    ] as [string, string, unknown[], string][]) {
      await receive({ id, method, params: { ...about(method), ...(method === RUN ? { command: "ls" } : {}), availableDecisions: list } });
      await onlyRefuses(id, refusal);
    }
    await receive({ id: "garbled", method: RUN, params: { ...about(RUN), command: "ls", availableDecisions: "accept" } });
    expect(card().textContent).toContain("cannot show (availableDecisions)");
    await onlyRefuses("garbled", "Deny");
    // The wider answer alone is offered, and Enter, which would give the other one, does nothing.
    await receive({ id: "wider", method: RUN, params: { ...about(RUN), command: "ls", availableDecisions: ["acceptForSession", "decline"] } });
    expect(approving()).toHaveLength(1);
    await key("Enter");
    expect(answerOf("wider")).toBeUndefined();
    await press(approving()[0]!);
    expect(answerOf("wider")!.result).toEqual({ decision: "acceptForSession" });
    // Without a list both are there, as before.
    await receive({ id: "both", method: CHANGE, params: ids });
    expect(approving()).toHaveLength(2);
    await key("Enter");
    expect(answerOf("both")!.result).toEqual({ decision: "accept" });
  });

  it("gives no approval for an older change request without its files", async () => {
    await openTask();
    for (const [index, fileChanges] of [undefined, null, {}, { "b.ts": { type: "chmod" } }, { "a.ts": { type: "add", content: "" }, "b.ts": { content: "" } }].entries()) {
      const id = `older-${index}`;
      await receive({ id, method: "applyPatchApproval", params: { conversationId: "thread-1", callId: "i1", ...(fileChanges === undefined ? {} : { fileChanges }), grantRoot: "/srv/shared" } });
      expect(card().textContent, id).toContain("cannot show (fileChanges)");
      await onlyRefuses(id, "Stop the turn");
    }
  });

  it("the plain card shows the command and what happens to each file while its details are closed", async () => {
    await openTask({ desk_work: true }, { [FOLDER]: "files" });
    const closed = () => host.querySelector(".desk-approval-details-toggle")!.getAttribute("aria-expanded");
    await receive({ id: "run", method: RUN, params: { ...about(RUN), command: "make all; rm -rf /srv/old", reason: "to build" } });
    expect(closed()).toBe("false");
    for (const words of ["make all; rm -rf /srv/old", "to build"]) expect(card().textContent).toContain(words);
    await press("Allow");
    expect(answerOf("run")!.result).toEqual({ decision: "accept" });
    await started("many", [KNOWN, { path: "b.ts", kind: { type: "delete" }, diff: "" }, { path: "c.ts", kind: { type: "update", move_path: "/srv/c.ts" }, diff: "" }]);
    await receive({ id: "many", method: CHANGE, params: { ...ids, itemId: "many" } });
    expect(closed()).toBe("false");
    for (const words of ["Create src/a.ts", "Delete b.ts", "Move c.ts to /srv/c.ts"]) expect(card().textContent).toContain(words);
    await press("Allow");
    expect(answerOf("many")!.result).toEqual({ decision: "accept" });
  });

  /** Why the card of a shared case offers no approval. */
  const why = (entry: object) => ({ over: "already over", unreadable: "did not say that this step is in progress" })[(entry as { state?: string }).state ?? ""] ?? "cannot show";
  /** A message of the shared cases, about this window's thread and turn. */
  const here = <T,>(message: T): T => JSON.parse(JSON.stringify(message).replaceAll('"t1"', '"thread-1"').replaceAll('"u1"', '"turn-1"')) as T;
  type Step = { snapshot?: unknown[] } & Record<string, unknown>;
  /** The window's button, held while something else happens. */
  const allow = () => [...card().querySelectorAll<HTMLButtonElement>(".buttons button")].find((button) => button.textContent === approving()[0])!;
  async function step(message: Step) {
    if (!message.snapshot) return receive(here(message));
    // The window reads a thread again once its server is back.
    snapshot = here(message.snapshot);
    const reads = sent.filter((entry) => entry.method === "thread/read").length;
    await receive({ method: "thread/status/changed", params: { threadId: "thread-1", status: { type: "systemError" } } });
    await receive({ method: "thread/status/changed", params: { threadId: "thread-1", status: { type: "idle" } } });
    await vi.waitFor(() => expect(sent.filter((entry) => entry.method === "thread/read").length).toBeGreaterThan(reads), 4000);
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 0)); });
  }

  describe.each(VIEWS)("the %s card shows and answers the newest message of the item", (_view, features, views) => {
    it.each(vectors.newest.map((entry) => [entry.name, entry] as const))("%s", async (_name, { steps, request, files, command, approve, ...rest }) => {
      await openTask(features, views);
      for (const message of steps as unknown as Step[]) await step(message);
      await receive({ ...here(request), id: "now" });
      for (const words of [...files, command]) expect(card().textContent).toContain(words);
      if (!approve) {
        expect(card().textContent).toContain(why(rest));
        return onlyRefuses("now", "Deny");
      }
      for (const other of ["Create a.ts", "Delete b.ts"]) if (!(files as string[]).includes(other)) expect(card().textContent).not.toContain(other);
      await press(approving()[0]!);
      expect(answerOf("now")!.result).toEqual({ decision: "accept" });
    });

    // The request waits while the messages come: later news can only withdraw the approval.
    it.each(vectors.newest.filter(({ steps }) => steps.length > 1).map((entry) => [entry.name, entry] as const))("%s, while it waits", async (_name, { steps, request, waiting }) => {
      await openTask(features, views);
      const [first, ...rest] = steps as unknown as Step[];
      await step(first);
      await receive({ ...here(request), id: "now" });
      for (const message of rest) await step(message);
      if (!waiting) {
        if (host.querySelector(".approval")) await (ends(rest) ? onlyCloses("now") : onlyRefuses("now", "Deny"));
        return;
      }
      await press(approving()[0]!);
      expect(answerOf("now")!.result).toEqual({ decision: "accept" });
    });

    describe.each(vectors.orders.map((entry) => [entry.name, here(entry)] as const))("%s", (_name, order) => {
      const { before, files, approve, seen, after, passes, waits } = order as typeof order & { waits?: boolean };
      const open = async () => {
        await openTask(features, views);
        for (const message of before) await receive(message);
        for (const words of files) expect(card().textContent).toContain(words);
      };

      it("is drawn, and answered with what it shows", async () => {
        await open();
        if (!approve) return onlyRefuses(7, "Deny");
        await press(approving()[0]!);
        expect(answerOf(7)).toEqual({ id: 7, result: { decision: "accept" }, seen });
      });

      it("takes no press on a card from before the news", async () => {
        await open();
        if (approve) await act(async () => { const button = allow(); for (const message of after) arrive(message); button.click(); });
        else for (const message of after) await receive(message);
        expect(answerOf(7)?.result).toEqual(passes ? { decision: "accept" } : undefined);
      });

      it("is drawn again with the news", async () => {
        await open();
        for (const message of after) await receive(message);
        // A newer request about the same item has the same words.
        const newer = after.some((message) => "id" in message && message.id !== 7 && "method" in message);
        if (waits === false) for (const words of newer ? [] : files) expect(host.querySelector(".approval")?.textContent ?? "").not.toContain(words);
        else if (passes) {
          await press(approving()[0]!);
          expect(answerOf(7)).toEqual({ id: 7, result: { decision: "accept" }, seen });
        } else if (waits === undefined && host.querySelector(".approval") && !after.some((message) => "id" in message && "method" in message)) await (ends(after) ? onlyCloses(7) : onlyRefuses(7, "Deny"));
      });
    });

    it("answers for nothing that came and is not drawn yet", async () => {
      await openTask(features, views);
      const list = (id: string, changes: unknown) => ({ method: "item/fileChange/patchUpdated", params: { ...ids, itemId: id, changes } });
      const removed = { path: "b.ts", kind: { type: "delete" }, diff: "" };
      const asks = async (id: string) => {
        await started(id, [KNOWN]);
        await receive({ id, method: CHANGE, params: { ...ids, itemId: id } });
        expect(approving().length).toBeGreaterThan(0);
      };
      // In one act nothing is drawn between the message and the press.
      for (const [index, news] of [(id: string) => list(id, [KNOWN, removed]), (id: string) => list(id, null), (id: string) => ({ id, method: CHANGE, params: { ...ids, itemId: id, grantRoot: "/srv" } })].entries()) {
        for (const by of ["button", "key"]) {
          const id = `late-${index}-${by}`;
          await asks(id);
          await act(async () => {
            const button = allow();
            arrive(news(id));
            if (by === "button") button.click();
            else host.querySelector(".composer textarea")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
          });
          expect(answerOf(id), id).toBeUndefined();
          await receive({ method: "serverRequest/resolved", params: { threadId: "thread-1", requestId: id } });
        }
      }
      // What came says the same: the answer goes out. The text of a change is on no card.
      await asks("same");
      await act(async () => { const button = allow(); arrive(list("same", [{ ...KNOWN, diff: "more" }])); button.click(); });
      expect(answerOf("same")!.result).toEqual({ decision: "accept" });
    });

    it("takes a request sent again under its id as the one that waits", async () => {
      await openTask(features, views);
      await receive({ id: "again", method: RUN, params: { ...about(RUN), command: "make" } });
      await receive({ id: "again", method: RUN, params: { ...about(RUN), command: "make install" } });
      expect(host.querySelectorAll(".approval")).toHaveLength(1);
      expect(card().textContent).toContain("make install");
      await receive({ id: "again", method: RUN, params: { ...about(RUN), command: "make install", deviceAccess: ["usb"] } });
      await onlyRefuses("again", "Deny");
    });

    it.each([
      [CHANGE, { ...ids, itemId: "i1" }, { grantRoot: "/srv" }, "/srv"],
      ["item/permissions/requestApproval", { ...ids, itemId: "p", cwd: "/w", permissions: { network: { enabled: true } } }, { reason: "to fetch" }, "to fetch"],
      ["execCommandApproval", { conversationId: "thread-1", callId: "c", command: ["ls"], cwd: "/w", parsedCmd: [] }, { command: ["rm", "a"] }, "rm a"],
      ["applyPatchApproval", { conversationId: "thread-1", callId: "c", fileChanges: { "a.ts": { type: "add", content: "" } } }, { fileChanges: { "b.ts": { type: "delete", content: "" } } }, "Delete b.ts"],
    ])("draws a %s that is sent again, and one with a field it does not know takes no approval", async (method, params, more, words) => {
      await openTask(features, views);
      await receive({ id: "again", method, params });
      expect(approving().length).toBeGreaterThan(0);
      await receive({ id: "again", method, params: { ...params, ...more } });
      expect(host.querySelectorAll(".approval")).toHaveLength(1);
      expect(card().textContent).toContain(words);
      expect(approving().length).toBeGreaterThan(0);
      await receive({ id: "again", method, params: { ...params, ...more, another: true } });
      expect(card().textContent).toContain("cannot show (another)");
      expect(approving()).toEqual([]);
    });

    it.each([
      ["serverRequest/resolved", { threadId: "thread-1", requestId: "gone" }],
      ["thread/archived", { threadId: "thread-1" }],
      ["thread/deleted", { threadId: "thread-1" }],
    ])("has no card any more after %s", async (method, params) => {
      await openTask(features, views);
      await receive({ id: "gone", method: RUN, params: { ...about(RUN), command: "make" } });
      expect(host.querySelector(".approval")).not.toBeNull();
      await receive({ method, params });
      expect(host.querySelector(".approval")).toBeNull();
      expect(answerOf("gone")).toBeUndefined();
    });

    it("keeps card and answer through messages that say nothing of what is asked", async () => {
      await openTask(features, views);
      await receive({ id: "stays", method: CHANGE, params: { ...ids, itemId: "i1" } });
      const before = card().textContent;
      const REVIEWED = { type: "applyPatch", cwd: "/work", files: ["/work/other.ts"] };
      for (const [method, params] of [
        ["item/fileChange/outputDelta", { ...ids, itemId: "i1", delta: "x" }],
        ["item/commandExecution/outputDelta", { ...ids, itemId: "i1", delta: "x" }],
        ["item/commandExecution/terminalInteraction", { ...ids, itemId: "i1", processId: "1", stdin: "y" }],
        ["item/agentMessage/delta", { ...ids, itemId: "m1", delta: "x" }],
        ["turn/diff/updated", { ...ids, diff: "diff --git a/z.ts b/z.ts" }],
        ["thread/environment/disconnected", { threadId: "thread-1", environmentId: "e" }],
        ["thread/status/changed", { threadId: "thread-1", status: { type: "active", activeFlags: ["waitingOnApproval"] } }],
        ["thread/closed", { threadId: "thread-1" }],
        ["thread/reverted", { threadId: "thread-1" }],
        ["autoApprovalReview/strictReviewRequired", { ...ids, startedAtMs: 1 }],
        ["item/autoApprovalReview/started", { ...ids, startedAtMs: 1, reviewId: "r1", targetItemId: "i1", review: { status: "inProgress", riskLevel: null, userAuthorization: null, rationale: null }, action: REVIEWED }],
        ["item/autoApprovalReview/completed", { ...ids, startedAtMs: 1, completedAtMs: 2, reviewId: "r1", targetItemId: "i1", decisionSource: "agent", review: { status: "denied", riskLevel: "high", userAuthorization: "low", rationale: "x" }, action: REVIEWED }],
      ] as const) {
        await receive({ method, params });
        expect(card().textContent, method).toBe(before);
      }
      await press(approving()[0]!);
      expect(answerOf("stays")!.result).toEqual({ decision: "accept" });
    });

    it("takes the item of the request's own turn, not one of the same id in another", async () => {
      await openTask(features, views);
      await started("twice", [KNOWN]);
      await receive({ method: "item/started", params: { ...ids, turnId: "turn-2", item: { type: "fileChange", id: "twice", status: "inProgress", changes: [{ path: "b.ts", kind: { type: "delete" }, diff: "" }] } } });
      await receive({ id: "two", method: CHANGE, params: { ...ids, turnId: "turn-2", itemId: "twice" } });
      expect(card().textContent).toContain("Delete b.ts");
      expect(card().textContent).not.toContain("Create src/a.ts");
      await press(labels().find((label) => /^(Deny|Don.t allow)$/.test(label ?? ""))!);
      await receive({ id: "one", method: CHANGE, params: { ...ids, itemId: "twice" } });
      expect(card().textContent).toContain("Create src/a.ts");
      expect(card().textContent).not.toContain("Delete b.ts");
    });
  });

  it("gives an older change request only for operations that have their own fields and text", async () => {
    await openTask();
    const ask = (id: string, change: unknown) => receive({ id, method: "applyPatchApproval", params: { conversationId: "thread-1", callId: "i1", fileChanges: { "a.ts": { type: "add", content: "" }, "b.ts": change } } });
    for (const [index, change] of [
      { type: "add", unified_diff: "" }, { type: "add", content: "", unified_diff: "" }, { type: "add", content: "", move_path: "c.ts" }, { type: "add" }, { type: "add", content: 7 }, { type: "add", content: null },
      { type: "delete", unified_diff: "" }, { type: "delete", content: "", move_path: "c.ts" }, { type: "delete" }, { type: "delete", content: ["x"] },
      { type: "update", content: "" }, { type: "update", unified_diff: "", content: "" }, { type: "update", move_path: null }, { type: "update", unified_diff: {}, move_path: null }, { type: "update", unified_diff: "", move_path: 7 }, { type: "update", unified_diff: "", move_path: "" },
    ].entries()) {
      const id = `variant-${index}`;
      await ask(id, change);
      expect(card().textContent, id).toContain("cannot show (fileChanges)");
      await onlyRefuses(id, "Stop the turn");
    }
    for (const [index, [change, words]] of ([
      [{ type: "add", content: "x" }, "Create b.ts"], [{ type: "delete", content: "x" }, "Delete b.ts"],
      [{ type: "update", unified_diff: "x", move_path: null }, "Change b.ts"], [{ type: "update", unified_diff: "x", move_path: "c.ts" }, "Move b.ts to c.ts"],
    ] as const).entries()) {
      await ask(`older-${index}`, change);
      expect(card().textContent).toContain(words);
      await press("Allow once");
      expect(answerOf(`older-${index}`)!.result).toEqual({ decision: "approved" });
    }
  });

  it("offers a lasting rule only when it understands all of the listed answer, and sends that one", async () => {
    await openTask();
    const prefix = { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["make", "all"] } };
    const rule = (action: string) => ({ applyNetworkPolicyAmendment: { network_policy_amendment: { host: "files.example", action } } });
    const lasting = () => labels().filter((label) => /^Always/.test(label ?? ""));
    for (const [index, decision] of [
      { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["make"], scope: "machine" } }, { ...prefix, unsandboxed: true }, { ...prefix, ...rule("allow") },
      { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["make", 7] } }, { acceptWithExecpolicyAmendment: { execpolicy_amendment: [] } },
      { applyNetworkPolicyAmendment: { network_policy_amendment: { host: "files.example", action: "allow", ports: [22] } } },
      { applyNetworkPolicyAmendment: { network_policy_amendment: { host: "files.example", action: "allow" }, session: true } }, { ...rule("allow"), unsandboxed: true }, rule("ask"),
    ].entries()) {
      const id = `more-${index}`;
      await receive({ id, method: RUN, params: { ...about(RUN), command: "make all", availableDecisions: [decision, "decline"] } });
      await onlyRefuses(id, "Deny");
    }
    for (const [index, [decision, label]] of ([[prefix, "Always allow make all …"], [rule("allow"), "Always allow files.example"], [rule("deny"), "Always block files.example"]] as const).entries()) {
      const id = `known-${index}`;
      await receive({ id, method: RUN, params: { ...about(RUN), command: "make all", availableDecisions: ["accept", decision, "decline"] } });
      expect(lasting()).toEqual([label]);
      await press(label);
      expect(answerOf(id)!.result).toEqual({ decision });
    }
    // A rule beside one that is not understood is no approval either: the list cannot be read (tracker #4062).
    await receive({ id: "both", method: RUN, params: { ...about(RUN), command: "make", availableDecisions: [{ ...prefix, unsandboxed: true }, { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["ma\u202eke"] } }, "decline"] } });
    await onlyRefuses("both", "Deny");
    // What cannot be seen in a rule is written out.
    await receive({ id: "unseen", method: RUN, params: { ...about(RUN), command: "make", availableDecisions: [{ acceptWithExecpolicyAmendment: { execpolicy_amendment: ["ma\u202eke"] } }, "decline"] } });
    expect(lasting()).toEqual(["Always allow ma\\u{202e}ke …"]);
    await press(lasting()[0]!);
    expect(answerOf("unseen")!.result).toEqual({ decision: { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["ma\u202eke"] } } });
  });
});
