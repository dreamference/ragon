// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import vectors from "../../../ragon-rs/web/vectors/approval-scope.json";
import { sshProject } from "./bridge";
import { SshProjectDialog } from "./SshProjectDialog";

vi.mock("./bridge", () => ({
  sshProject: { open: vi.fn(), close: vi.fn(), listen: vi.fn(), transport: { send: vi.fn() } },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Sent = { id?: unknown; method?: string; result?: unknown };
const CHAT = { id: "t1", cwd: "/project", turns: [] as unknown[] };

let host: HTMLDivElement;
let root: Root;
let receive: (message: unknown) => void;
let sent: Sent[];
let chat: typeof CHAT;

beforeEach(() => {
  sent = [];
  chat = CHAT;
  vi.mocked(sshProject.open).mockResolvedValue("/project");
  vi.mocked(sshProject.close).mockResolvedValue(undefined);
  vi.mocked(sshProject.listen).mockImplementation((message) => {
    receive = message;
    return () => {};
  });
  vi.mocked(sshProject.transport.send).mockImplementation(async (message) => {
    const { id, method } = message as Sent;
    sent.push(message as Sent);
    const result = method === "thread/list" ? { data: [CHAT], nextCursor: null } : { thread: chat };
    if (id !== undefined && method) queueMicrotask(() => receive({ id, result }));
  });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const button = (name: string) => [...host.querySelectorAll("button")].find((entry) => entry.textContent === name)!;
const press = (name: string) => act(async () => {
  button(name).click();
  await new Promise((resolve) => setTimeout(resolve, 0));
});
const card = () => host.querySelector('[aria-label="Approval"]')!;

/** Connects and opens the chat in the list. */
async function openChat() {
  await act(async () => root.render(<SshProjectDialog onClose={() => {}} accountRefusal={() => null} />));
  await act(async () => {
    host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  await press("t1");
}
const push = (message: unknown) => act(async () => receive(message));
const ask = (params: object) => push({
  id: 7, method: "item/fileChange/requestApproval",
  params: { threadId: "t1", turnId: "u1", itemId: "i1", startedAtMs: 0, ...params },
});
const item = (changes: unknown[]) => ({ type: "fileChange", id: "i1", status: "inProgress", changes });

it("bug #5658: Stop requested while starting interrupts once the turn id arrives", async () => {
  await openChat();
  const answer = vi.mocked(sshProject.transport.send).getMockImplementation()!;
  vi.mocked(sshProject.transport.send).mockImplementation(async (message) => {
    if ((message as Sent).method === "turn/start") sent.push(message as Sent);
    else await answer(message);
  });
  await act(async () => {
    const textarea = host.querySelector("textarea")!;
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, "Start a command");
    textarea.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await press("Send");
  const started = sent.find(({ method }) => method === "turn/start");
  expect(started).toBeDefined();
  expect(button("Stop turn")).toBeDefined();
  await press("Stop turn");
  expect(sent.some(({ method }) => method === "turn/interrupt")).toBe(false);

  const turn = { id: "u1" };
  await push({ method: "turn/started", params: { threadId: "t1", turn } });
  await push({ id: started!.id, result: { turn } });
  expect(sent.filter(({ method }) => method === "turn/interrupt")).toEqual([
    expect.objectContaining({ params: { threadId: "t1", turnId: "u1" } }),
  ]);
  expect(sent.filter(({ method }) => method === "thread/backgroundTerminals/clean")).toEqual([
    expect.objectContaining({ params: { threadId: "t1" } }),
  ]);
});

it("bug #5658: an SSH approval can stop its turn", async () => {
  await openChat();
  await ask({ availableDecisions: ["decline", "cancel"] });
  expect(button("Stop turn")).toBeDefined();
  await press("Stop turn");
  expect(sent.at(-1)).toMatchObject({ id: 7, result: { decision: "cancel" } });
});

it("names every file a change approval covers, and approves it once", async () => {
  await openChat();
  await push({ method: "item/started", params: { threadId: "t1", turnId: "u1", startedAtMs: 0, item: item([
    { path: "src/new.ts", kind: { type: "add" }, diff: "" },
    { path: "src/old.ts", kind: { type: "delete" }, diff: "" },
    { path: "src/app.ts", kind: { type: "update", move_path: null }, diff: "" },
    { path: "a.ts", kind: { type: "update", move_path: "b.ts" }, diff: "" },
  ]) } });
  await ask({});
  expect([...card().querySelectorAll("li")].map((line) => line.textContent)).toEqual([
    "Create src/new.ts", "Delete src/old.ts", "Change src/app.ts", "Move a.ts to b.ts",
  ]);
  await press("Approve once");
  expect(sent.at(-1)).toMatchObject({ id: 7, result: { decision: "accept" } });
  expect(card()).toBeNull();
});

it("follows a change that grew after it started", async () => {
  await openChat();
  await push({ method: "item/started", params: { threadId: "t1", turnId: "u1", startedAtMs: 0, item: item([]) } });
  await push({ method: "item/fileChange/patchUpdated", params: { threadId: "t1", turnId: "u1", itemId: "i1", changes: [{ path: "late.ts", kind: { type: "add" }, diff: "" }] } });
  await ask({});
  expect(card().textContent).toContain("Create late.ts");
});

it("shows the granted folder beside the reason", async () => {
  await openChat();
  await push({ method: "item/started", params: { threadId: "t1", turnId: "u1", startedAtMs: 0, item: item([{ path: "/srv/shared/a.ts", kind: { type: "add" }, diff: "" }]) } });
  await ask({ reason: "Needs to write outside the project", grantRoot: "/srv/shared" });
  expect(card().textContent).toContain("Needs to write outside the project");
  expect(card().textContent).toContain("Write anywhere under /srv/shared until this chat ends");
  expect(button("Approve once").disabled).toBe(false);
});

it("does not approve a granted folder whose files it does not know", async () => {
  await openChat();
  await ask({ grantRoot: "/srv/shared" });
  expect(card().textContent).toContain("Write anywhere under /srv/shared until this chat ends");
  expect(card().textContent).toContain("cannot show (files)");
  expect(button("Approve once").disabled).toBe(true);
});

it("finds the files of a resumed chat's waiting change", async () => {
  chat = { ...CHAT, turns: [{ id: "u1", items: [item([{ path: "kept.ts", kind: { type: "add" }, diff: "" }])] }] };
  await openChat();
  await ask({});
  expect(card().textContent).toContain("Create kept.ts");
});

it("only lets a change with an entry it cannot read be declined (tracker #3967)", async () => {
  await openChat();
  await push({ method: "item/started", params: { threadId: "t1", turnId: "u1", startedAtMs: 0, item: item([{ path: "new.ts", kind: { type: "add" }, diff: "" }, { path: "odd.ts" }]) } });
  await ask({ grantRoot: "/srv/shared" });
  expect([...card().querySelectorAll("li")].map((line) => line.textContent)).toEqual([
    "Write anywhere under /srv/shared until this chat ends", "Create new.ts", "Unknown change to odd.ts",
  ]);
  expect(card().textContent).toContain("The host did not say what it does to every file, so it can only be declined.");
  expect(button("Approve once").disabled).toBe(true);
  await press("Decline");
  expect(sent.at(-1)).toMatchObject({ id: 7, result: { decision: "decline" } });
});

it("only lets a change that names nothing be declined", async () => {
  await openChat();
  await ask({ reason: "Trust me" });
  expect(card().textContent).toContain("The host did not say which files this changes");
  expect(button("Approve once").disabled).toBe(true);
  await press("Decline");
  expect(sent.at(-1)).toMatchObject({ id: 7, result: { decision: "decline" } });
});

it("shows all a command asks for, and approves it only when it can", async () => {
  await openChat();
  const run = (params: object) => push({ id: 7, method: "item/commandExecution/requestApproval", params: { threadId: "t1", turnId: "u1", itemId: "c1", startedAtMs: 0, ...params } });
  await run({ command: "ls", cwd: "/project/sub", reason: "to look", additionalPermissions: { network: { enabled: true }, fileSystem: { read: null, write: ["/srv/out"] } } });
  for (const word of ["ls", "/project/sub", "to look", "Network access", "/srv/out"]) expect(card().textContent).toContain(word);
  expect(button("Approve once").disabled).toBe(false);
  await run({ command: null, networkApprovalContext: { host: "files.example", protocol: "https" } });
  expect(card().textContent).toContain("files.example");
  expect(button("Approve once").disabled).toBe(false);
  await run({ command: "ls", deviceAccess: ["usb"] });
  expect(card().textContent).toContain("Answer it in Ragon on the SSH host.");
  expect(button("Approve once").disabled).toBe(true);
  await press("Decline");
  expect(sent.at(-1)).toMatchObject({ id: 7, result: { decision: "decline" } });
});

it.each([
  ["an operation it does not know", { path: "b.ts", kind: { type: "chmod" }, diff: "" }],
  ["an operation field it does not know", { path: "b.ts", kind: { type: "update", mode: "0777" }, diff: "" }],
])("does not approve a change where one file of two has %s", async (_name, change) => {
  await openChat();
  await push({ method: "item/started", params: { threadId: "t1", turnId: "u1", startedAtMs: 0, item: item([{ path: "a.ts", kind: { type: "add" }, diff: "" }, change]) } });
  await ask({});
  expect(card().textContent).toContain("cannot show (files)");
  expect(button("Approve once").disabled).toBe(true);
});

it("approves only a request that takes it", async () => {
  await openChat();
  await push({ method: "item/started", params: { threadId: "t1", turnId: "u1", startedAtMs: 0, item: item([{ path: "a.ts", kind: { type: "add" }, diff: "" }]) } });
  for (const list of [["decline"], ["acceptForSession", "cancel"], []]) {
    await ask({ availableDecisions: list });
    expect(card().textContent).toContain("This request cannot be approved from here. Answer it in Ragon on the SSH host.");
    expect(button("Approve once").disabled).toBe(true);
    await press("Decline");
    expect(sent.at(-1)).toMatchObject({ id: 7, result: { decision: "decline" } });
  }
  await ask({ availableDecisions: ["accept", "decline"] });
  await press("Approve once");
  expect(sent.at(-1)).toMatchObject({ id: 7, result: { decision: "accept" } });
});

/** Why the card of a shared case offers no approval. */
const why = (entry: object) => ({ over: "already over", unreadable: "did not say that this step is in progress" })[(entry as { state?: string }).state ?? ""] ?? "cannot show";

it.each(vectors.newest.map((entry) => [entry.name, entry] as const))("shows and answers the newest message of the item: %s", async (_name, { steps, request, files, command, approve, ...rest }) => {
  // This dialog reads a chat once, as it opens it: a snapshot after other messages is answered to a chat that is already open.
  const opened = steps.findIndex((entry) => "snapshot" in entry);
  if (opened >= 0) chat = { ...CHAT, turns: [{ id: "u1", items: (steps[opened] as { snapshot: unknown[] }).snapshot }] };
  if (opened > 0) {
    // The messages before it come while the chat is being opened.
    const answer = vi.mocked(sshProject.transport.send).getMockImplementation()!;
    vi.mocked(sshProject.transport.send).mockImplementation(async (message) => {
      if ((message as Sent).method === "thread/resume") for (const entry of steps.slice(0, opened)) receive(entry);
      return answer(message);
    });
  }
  await openChat();
  for (const message of steps.slice(opened + 1)) await push(message);
  await push({ ...request, id: 7 });
  for (const words of [...files, command]) expect(card().textContent).toContain(words);
  expect(button("Approve once").disabled).toBe(!approve);
  if (!approve) expect(card().textContent).toContain(why(rest));
  for (const other of ["Create a.ts", "Delete b.ts"]) if (!(files as string[]).includes(other)) expect(card().textContent).not.toContain(other);
  await press(approve ? "Approve once" : "Decline");
  expect(sent.at(-1)).toMatchObject({ id: 7, result: { decision: approve ? "accept" : "decline" } });
});

const answers = () => sent.filter((entry) => entry.id === 7 && !entry.method);

// The request waits while the messages come: later news can only withdraw the approval.
it.each(vectors.newest.filter(({ steps }) => steps.length > 1 && !steps.some((step) => "snapshot" in step)).map((entry) => [entry.name, entry] as const))("follows the item while the request waits: %s", async (_name, { steps, request, waiting }) => {
  await openChat();
  await push(steps[0]);
  await push({ ...request, id: 7 });
  for (const message of steps.slice(1)) await push(message);
  if (!waiting) return expect(button("Approve once")?.disabled ?? true).toBe(true);
  await press("Approve once");
  expect(answers()).toEqual([expect.objectContaining({ id: 7, result: { decision: "accept" } })]);
});

type Message = { id?: unknown; method?: string; params?: { threadId?: string } };
/** What the project passes on (ssh-project.ts): what is about its chat, and that a request is over when another chat's took its place. */
const own = (messages: readonly unknown[]) => (messages as Message[]).flatMap((message) =>
  !message.method || message.params?.threadId === "t1" ? [message]
    : message.id === 7 ? [{ method: "serverRequest/resolved", params: { threadId: "t1", requestId: 7 } }] : []);

describe.each(vectors.orders.map((entry) => [entry.name, entry] as const))("%s", (_name, order) => {
  const { files, approve, seen, passes, waits } = order as typeof order & { waits?: boolean };
  const [before, after] = [own(order.before), own(order.after)];
  const open = async () => {
    await openChat();
    for (const message of before) await push(message);
    for (const words of files) expect(card().textContent).toContain(words);
    expect(button("Approve once").disabled).toBe(!approve);
  };

  it("is answered with what the card shows", async () => {
    await open();
    await press(approve ? "Approve once" : "Decline");
    expect(answers()).toEqual([approve ? { id: 7, result: { decision: "accept" }, seen } : expect.objectContaining({ result: { decision: "decline" } })]);
  });

  it("takes no press on a card from before the news", async () => {
    await open();
    await act(async () => {
      const press = button("Approve once");
      for (const message of after) receive(message);
      press.click();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(answers().map((entry) => entry.result)).toEqual(passes ? [{ decision: "accept" }] : []);
  });

  it("is drawn again with the news", async () => {
    await open();
    for (const message of after) await push(message);
    // A newer request about the same item has the same words.
    const newer = after.some((message) => "id" in message && message.id !== 7 && message.method);
    if (waits === false) for (const words of newer ? [] : files) expect(host.querySelector('[aria-label="Approval"]')?.textContent ?? "").not.toContain(words);
    else if (passes || !after.some((message) => "id" in message && "method" in message)) expect(button("Approve once")?.disabled ?? true).toBe(!passes);
  });
});

it("closes the card of a request whose turn is over, and sends nothing", async () => {
  await openChat();
  await push({ id: 7, method: "item/commandExecution/requestApproval", params: { threadId: "t1", turnId: "u1", itemId: "c1", command: "ls" } });
  await push({ method: "turn/completed", params: { threadId: "t1", turn: { id: "u1", items: [], status: "completed", error: null } } });
  if (host.querySelector('[aria-label="Approval"]')) await press("Decline");
  expect(card()).toBeNull();
  expect(answers()).toEqual([]);
});

it("has no card any more once the request is resolved", async () => {
  await openChat();
  await push({ id: 7, method: "item/commandExecution/requestApproval", params: { threadId: "t1", turnId: "u1", itemId: "c1", startedAtMs: 0, command: "make" } });
  expect(card().textContent).toContain("make");
  await push({ method: "serverRequest/resolved", params: { threadId: "t1", requestId: 7 } });
  expect(host.textContent).not.toContain("Approve once");
  expect(sent.some((entry) => entry.id === 7 && entry.result)).toBe(false);
});
