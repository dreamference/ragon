// @vitest-environment happy-dom
// The approval cards of the whole window: a request comes from the app-server, and the card shows all
// it asks for. One request for each field, so a field left out of the card fails here.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// App.tsx reads the kind of window once, when it is loaded.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
});
import { App } from "./App";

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

const receive = (payload: unknown) => act(async () => {
  window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload } }));
  await new Promise((resolve) => setTimeout(resolve, 0));
});

/** The window with one task running: its agent has started the change `i1`. */
async function openTask(features: Record<string, unknown> = {}, folderViews: Record<string, string> = {}) {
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
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: FOLDER };
      if (message.type === "prefs/read") return { welcomed: true, folderViews };
      if (message.type === "desk/undo-list") return [];
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type !== "work/send") return null;
      const request = message.message as { id?: number; method?: string };
      sent.push(request);
      if (request.id !== undefined && request.method) {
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
}

const card = () => host.querySelector(".approval")!;
const labels = () => [...card().querySelectorAll(".buttons button")].map((button) => button.textContent);
const press = (label: string) => act(async () => [...card().querySelectorAll<HTMLButtonElement>(".buttons button")].find((button) => button.textContent === label)!.click());
const key = (name: string) => act(async () => {
  host.querySelector(".composer textarea")!.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true }));
});
const answerOf = (id: string) => sent.find((message) => message.id === id && !message.method);

beforeEach(() => {
  sent = [];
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

describe("the approval card", () => {
  it("shows every field of a request and takes the answer", async () => {
    await openTask();
    for (const [name, method, params, words] of FIELDS) {
      await receive({ id: name, method, params: { ...(method.startsWith("item/") ? ids : { conversationId: "thread-1", callId: "i1", threadId: undefined }), ...params } });
      for (const word of words) expect(card().textContent, name).toContain(word);
      expect(labels().some((label) => /^(Allow once|Grant for this turn)$/.test(label ?? "")), name).toBe(true);
      await press(labels().find((label) => /^(Allow once|Grant for this turn)$/.test(label ?? ""))!);
      expect(answerOf(name), name).toBeDefined();
      expect(host.querySelector(".approval"), name).toBeNull();
    }
    await receive({ id: "no", method: RUN, params: { ...ids, command: "ls" } });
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
      await receive({ id, method, params: { ...ids, ...params } });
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
    await receive({ id: "key", method: RUN, params: { ...ids, command: "ls", cwd: "/scratch/other" } });
    await key("Enter");
    expect(answerOf("key")!.result).toEqual({ decision: "accept" });
  });

  const started = (id: string, changes: unknown) => receive({ method: "item/started", params: { ...ids, item: { type: "fileChange", id, status: "inProgress", changes } } });
  const approving = () => labels().filter((label) => /allow|grant/i.test(label ?? "") && !/don.t/i.test(label ?? ""));
  /** The card offers no approval and the key gives none; its refusal goes out. */
  async function onlyRefuses(id: string, refusal: string) {
    expect(approving(), id).toEqual([]);
    await key("Enter");
    expect(answerOf(id), id).toBeUndefined();
    await press(refusal);
    expect(answerOf(id), id).toBeDefined();
    expect(JSON.stringify(answerOf(id)), id).not.toMatch(/accept|approved/);
  }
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
      await receive({ id, method, params: { ...ids, ...(method === RUN ? { command: "ls" } : {}), availableDecisions: list } });
      await onlyRefuses(id, refusal);
    }
    await receive({ id: "garbled", method: RUN, params: { ...ids, command: "ls", availableDecisions: "accept" } });
    expect(card().textContent).toContain("cannot show (availableDecisions)");
    await onlyRefuses("garbled", "Deny");
    // The wider answer alone is offered, and Enter, which would give the other one, does nothing.
    await receive({ id: "wider", method: RUN, params: { ...ids, command: "ls", availableDecisions: ["acceptForSession", "decline"] } });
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
    await receive({ id: "run", method: RUN, params: { ...ids, command: "make all; rm -rf /srv/old", reason: "to build" } });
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
});
