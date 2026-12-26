// @vitest-environment happy-dom
// The Jobs page's own controls, used in the whole Admin shell over the app's own transport; only the
// node's answers are stood in for, and each check reads what was sent to it and what the page shows.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { loadAdminLocale } from "../../../i18n";
import { AdminLayout } from "../../AdminShell";
import { connectAdmin } from "../../production";
import type { Session } from "../../transport";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "ana", role: "admin", apiKey: false };
const RUNNING = "a".repeat(16), DONE = "b".repeat(16), FAILED = "c".repeat(16), OTHER = "d".repeat(16), NEW = "e".repeat(16);
interface Operation { id: string; node: string; action: string; inputs: object; state: string; submittedAt: string; startedAt: string; error?: string }
const operation = (id: string, node: string, state: string, hour: number, inputs: object = {}): Operation => ({
  id, node, action: "services.restart", inputs, state,
  submittedAt: `2026-12-16T0${hour}:00:00Z`, startedAt: `2026-12-16T0${hour}:00:01Z` });

type Message = { type?: unknown } & Record<string, unknown>;
let root: Root;
let sent: Message[];
let operations: Operation[];
let locked: boolean;
let unreadable: boolean;
let password: string;

function answer(message: Message): { status: number; body: unknown } {
  if (message.type === "admin/v1/unlock") {
    if (message.password !== password) return { status: 403, body: {} };
    locked = false;
    return { status: 200, body: { ok: true } };
  }
  if (locked) return { status: 423, body: {} };
  switch (message.type) {
    case "admin/nodes": return { status: 200, body: { primary: "primary", nodes: [
      { id: "primary", name: "Primary", state: "online" }, { id: "second", name: "Second", state: "online" }] } };
    case "admin/catalogue": return { status: 200, body: {
      messages: { "admin/v1/operations": {} }, actions: { "services.restart": { risk: "risky" } } } };
    case "admin/v1/operations": return unreadable ? { status: 500, body: {} }
      : { status: 200, body: { items: operations.filter(item => item.node === message.node), nextPageToken: null } };
    case "admin/v1/operation": return { status: 200, body: operations.find(item => item.id === message.job) };
    case "admin/v1/operationLog": return { status: 200, body: { items: [], nextPageToken: null } };
    case "admin/run":
      operations.push(operation(NEW, String(message.node), "running", 5, message.inputs as object));
      return { status: 200, body: { ok: true, job: NEW, result: { summary: "started" } } };
    default: return { status: 404, body: {} };
  }
}

const find = <E extends HTMLElement = HTMLElement>(id: string) => document.body.querySelector<E>(`[data-admin-control="${id}"]`);
const settle = () => act(async () => { for (let i = 0; i < 40; i += 1) await Promise.resolve(); });
async function click(id: string): Promise<void> {
  expect(find(id), `control ${id}`).not.toBeNull();
  await act(async () => find(id)!.click());
  await settle();
}
async function choose(id: string, value: string): Promise<void> {
  const select = find<HTMLSelectElement>(id)!;
  expect([...select.options].map(option => option.value)).toContain(value);
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await settle();
}
async function type(text: string): Promise<void> {
  const input = find<HTMLInputElement>("idle-unlock-password")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
const rows = () => [...document.body.querySelectorAll("tr[data-job-id]")].map(row => row.getAttribute("data-job-id"));
const asked = (kind: string) => sent.filter(message => message.type === kind);

async function open(): Promise<void> {
  const transport = await connectAdmin(async message => {
    sent.push(message as Message);
    return answer(message as Message);
  }, true);
  root = createRoot(document.body.appendChild(document.createElement("div")));
  await act(async () => root.render(h(AdminLayout, { session, transport, modes: null, phone: false, initialArea: "jobs" })));
  await settle();
}

beforeEach(async () => {
  await loadAdminLocale("en");
  sent = [];
  locked = false;
  unreadable = false;
  password = "right one";
  operations = [
    operation(DONE, "primary", "succeeded", 3), operation(RUNNING, "primary", "running", 1),
    operation(FAILED, "primary", "failed", 2, { service: "relay" }), operation(OTHER, "second", "succeeded", 4),
  ];
});
afterEach(() => {
  act(() => root.unmount());
  document.body.innerHTML = "";
  window.history.replaceState(null, "", window.location.pathname);
});

describe("the Jobs page's controls in the Admin shell", () => {
  it("shows the jobs in the state that is chosen, and says when none is", async () => {
    await open();
    expect(rows()).toEqual([RUNNING, DONE, FAILED]);
    sent.length = 0;
    await choose("jobs-filter-state", "active");
    expect(rows()).toEqual([RUNNING]);
    await choose("jobs-filter-state", "completed");
    expect(rows()).toEqual([DONE, FAILED]);
    await choose("jobs-filter-state", "all");
    expect(rows()).toEqual([RUNNING, DONE, FAILED]);
    expect(asked("admin/v1/operations")).toEqual([]); // the filter narrows what was already read

    operations = operations.filter(item => item.id !== RUNNING);
    await act(async () => root.unmount());
    await open();
    await choose("jobs-filter-state", "active");
    expect(rows()).toEqual([]);
    expect(find("jobs-empty-filter")!.textContent).toBe("No jobs match the selected filter.");
  });

  it("adds the other nodes' jobs for the whole fleet and takes them away again for one node", async () => {
    await open();
    const nodesShown = () => [...document.body.querySelectorAll("tr[data-job-id]")].map(row => row.children[1].textContent);
    // The app's one look at the primary as it connects, then the page reads every node as it opens.
    expect(asked("admin/v1/operations").map(message => message.node)).toEqual(["primary", "primary", "second"]);
    sent.length = 0;
    await choose("jobs-scope", "fleet");
    expect(rows()).toEqual([RUNNING, OTHER, DONE, FAILED]);
    expect(nodesShown()).toEqual(["Primary", "Second", "Primary", "Primary"]);
    await choose("jobs-scope", "node");
    expect(rows()).toEqual([RUNNING, DONE, FAILED]);
    expect(asked("admin/v1/operations")).toEqual([]); // neither change of scope reads anything again
  });

  it("reads the jobs of every node again on Refresh and shows what changed", async () => {
    await open();
    await choose("jobs-scope", "fleet");
    operations = operations.map(item => item.id === RUNNING ? { ...item, state: "succeeded" } : item);
    operations.push(operation(NEW, "second", "running", 5));
    sent.length = 0;
    expect(rows()).not.toContain(NEW);
    await click("jobs-refresh");
    expect(asked("admin/v1/operations").map(message => message.node)).toEqual(["primary", "second"]);
    expect(rows()).toEqual([NEW, OTHER, DONE, FAILED, RUNNING]);
    expect(document.body.querySelector(`tr[data-job-id="${RUNNING}"]`)!.getAttribute("data-job-state")).toBe("done");

    unreadable = true;
    await click("jobs-refresh");
    expect(document.body.querySelector(".admin-jobs-page [role=alert]")!.textContent).toBe("The job inventory could not be refreshed.");
    expect(rows()).toHaveLength(5); // what was read before stays
    unreadable = false;
    await click("jobs-refresh");
    expect(document.body.querySelector(".admin-jobs-page [role=alert]")).toBeNull();
    expect(find<HTMLButtonElement>("jobs-refresh")!.disabled).toBe(false);
  });

  it("runs a failed job again with its own action and inputs after the confirmation, and opens the new job", async () => {
    await open();
    await click(`job-open-${FAILED}`);
    await click("job-retry");
    expect(asked("admin/run")).toEqual([]); // the action is risky: nothing runs before the confirmation
    const confirm = document.body.querySelectorAll("dialog")[1].querySelector<HTMLButtonElement>("button.primary")!;
    await act(async () => confirm.click());
    await settle();
    expect(asked("admin/run")).toEqual([expect.objectContaining({
      action: "services.restart", node: "primary", inputs: { service: "relay" } })]);
    expect(document.body.querySelectorAll("dialog")).toHaveLength(1);
    expect(asked("admin/v1/operation").at(-1)!.job).toBe(NEW);
    expect(document.body.querySelector("dialog .admin-job-meta dd")!.textContent).toBe("Running");
    expect(rows()).toContain(NEW);
  });

  it("stays locked for a wrong password, and with the right one loads the jobs it could not read", async () => {
    await open();
    locked = true;
    operations.push(operation(NEW, "primary", "running", 5));
    await click("jobs-refresh");
    expect(find("idle-unlock-password")).not.toBeNull();
    expect(rows()).not.toContain(NEW);
    expect(find<HTMLButtonElement>("idle-unlock-submit")!.disabled).toBe(true); // nothing typed yet

    sent.length = 0;
    await type("wrong one");
    await click("idle-unlock-submit");
    expect(sent).toEqual([{ type: "admin/v1/unlock", password: "wrong one" }]);
    expect(find("idle-unlock-error")!.textContent).toBe("The password was not accepted.");
    expect(rows()).not.toContain(NEW);

    await type("right one");
    await click("idle-unlock-submit");
    await vi.waitFor(() => expect(rows()).toContain(NEW));
    expect(asked("admin/v1/unlock").at(-1)!.password).toBe("right one");
    expect(find("idle-unlock-password")).toBeNull();
    expect(find<HTMLButtonElement>("jobs-refresh")!.disabled).toBe(false);
  });
});
