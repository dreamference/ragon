// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { sshProject } from "./bridge";
import { SshProjectDialog } from "./SshProjectDialog";

vi.mock("./bridge", () => ({
  sshProject: { open: vi.fn(), close: vi.fn(), listen: vi.fn(), transport: { send: vi.fn() } },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Sent = { id?: number; method?: string; result?: unknown };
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
  await act(async () => root.render(<SshProjectDialog onClose={() => {}} />));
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
