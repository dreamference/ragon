// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { POLICY } from "../../../../../shared/policy";
import { AdminPage } from "../../AdminShell";
import { en } from "../../english";
import { connectAdmin } from "../../production";
import { AdminAnswerError, type AdminTransport, type Result, type Session, type StepUpRequired } from "../../transport";
import { updatesText as text } from "./english";
import { parseRollbackOffer, rollbackView, versionNames } from "./updates";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const admin: Session = { user: "ana", role: "admin", accounts: true, signedIn: true, reachable: true, apiKey: false, local: false };
const kept = {
  state: "stable", enabled: true, button: true, command: "sudo ragon-rescue --rollback",
  installed: { id: "0.9.13-b", version: "0.9.13" }, previous: { id: "0.9.12-a", version: "0.9.12" },
  stops: ["model server", "web"], model_loads: true, needs_administrator: true,
};
type Answer = Result | StepUpRequired | Error;

const host = document.createElement("div");
let root: ReturnType<typeof createRoot>;
const openJob = vi.fn();
beforeEach(() => { document.body.append(host); root = createRoot(host); openJob.mockClear(); });
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });

/** The Updates page of a node whose `host.check` says `rollback`, and what it sent for the rollback. */
async function page(rollback: unknown, answers: Answer[] = [], session = admin) {
  const ids = ["host.check", "update.check", "update.rollback"];
  const actions = Object.fromEntries(ids.map(id => [id, POLICY.adminActions.actions[id]]));
  const connected = await connectAdmin(async msg => msg.type === "admin/nodes"
    ? { status: 200, body: { primary: "n", nodes: [{ id: "n", name: "Primary" }] } }
    : { status: 200, body: { actions } }, true);
  let checks = 0;
  const run = vi.fn<AdminTransport["run"]>(async request => {
    if (request.action === "host.check") {
      const now = Array.isArray(rollback) ? rollback[Math.min(checks, rollback.length - 1)] : rollback;
      checks += 1;
      if (now instanceof Error) throw now;
      return { summary: "", fields: { ok: true, checks: [], ...(now === undefined ? {} : { rollback: now }) } };
    }
    const answer = answers.shift();
    if (!answer) throw Error("nothing should be sent");
    if (answer instanceof Error) throw answer;
    return answer;
  });
  const stepUp = vi.fn(async () => "token");
  const transport = { ...connected, run, stepUp };
  await act(async () => root.render(
    <AdminPage area="updates" node={connected.nodes[0]} transport={transport} session={session} openJob={openJob} />));
  return { stepUp, sent: () => run.mock.calls.filter(([request]) => request.action === "update.rollback") };
}

const section = () => host.querySelector(".admin-rollback");
const button = () => host.querySelector<HTMLButtonElement>('.admin-rollback [data-ask-id="updates.rollback"]');
const legacyForm = () => host.querySelector(".admin-rollback") === null && host.textContent!.includes("Roll back an update");
const click = (element: Element | null | undefined) => act(async () => { (element as HTMLElement).click(); });
const inDialog = (label: string) => [...document.querySelectorAll<HTMLButtonElement>("dialog .dialog-buttons button")]
  .find(item => item.textContent === label);

async function typePassword() {
  const field = document.querySelector<HTMLInputElement>('dialog input[type="password"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, "sample-password");
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
async function confirmWithPassword() {
  await typePassword();
  await click(inDialog(text.button));
}

it("shows the button only with the switch on and a kept previous version", async () => {
  await page(kept);
  expect(button()?.textContent).toBe(text.button);
  expect(section()?.textContent).toContain(text.offer("Primary", "0.9.13", "0.9.12"));
  expect(host.textContent).not.toContain("Roll back an update");
});

it.each([
  ["switched off", { ...kept, enabled: false }, null],
  ["no previous version", { ...kept, previous: null }, text.noPrevious],
  ["an unfinished update", { ...kept, state: "candidate" }, text.unfinished],
  ["a record that cannot be read", { state: "unknown", button: false, command: "x" }, text.unknown],
  ["a record that needs repair", { state: "repair", enabled: true, button: true, command: "x" }, text.unknown],
])("shows no button and no older restore with %s", async (_name, rollback, line) => {
  await page(rollback);
  expect(button()).toBeNull();
  expect(section()?.querySelector('[role="status"]')?.textContent ?? null).toBe(line);
  expect(host.textContent).not.toContain("Roll back an update");
});

it("keeps the older restore, without the two versions, on a node that never set the feature up", async () => {
  await page(undefined);
  expect(legacyForm()).toBe(true);
  expect(host.textContent).not.toContain("Installed version");
  expect(host.textContent).not.toContain("Previous version");
});

it("does not offer the older restore when the node cannot be asked, and asks again", async () => {
  await page([Error("offline"), kept]);
  expect(section()?.textContent).toContain(text.unknown);
  expect(legacyForm()).toBe(false);
  await click(host.querySelector('[data-ask-id="updates.rollback-check"]'));
  expect(button()).not.toBeNull();
});

it("shows the command where the node cannot do it for the button", async () => {
  await page({ ...kept, button: false });
  expect(button()).toBeNull();
  expect(section()?.querySelector("output")?.textContent).toBe(kept.command);
});

it("says both versions, what stops and what stays, and cancel sends nothing", async () => {
  const { sent } = await page(kept);
  await click(button());
  const said = document.querySelector("dialog")!.textContent!;
  for (const line of [text.effect("Primary", "0.9.13", "0.9.12"), text.stops("model server, web"), text.modelLoads, text.dataStays]) {
    expect(said).toContain(line);
  }
  await click(inDialog(en.cancel));
  expect(document.querySelector("dialog")).toBeNull();
  expect(sent()).toEqual([]);
  expect(button()?.disabled).toBe(false);
});

it("confirm with the password sends the two versions of the dialog once and opens the job", async () => {
  const { sent, stepUp } = await page(kept, [{ summary: "Started.", job: "j1" }]);
  await click(button());
  expect(inDialog(text.button)?.disabled).toBe(true);
  await click(inDialog(text.button));
  expect(sent()).toEqual([]);
  await confirmWithPassword();
  expect(stepUp).toHaveBeenCalledOnce();
  expect(sent().map(([request]) => request)).toEqual([
    { primary: "n", action: "update.rollback", node: "n", inputs: { nodes: ["n"], installed: "0.9.13-b", previous: "0.9.12-a" } }]);
  expect(openJob).toHaveBeenCalledExactlyOnceWith("j1");
  expect(button()?.disabled).toBe(true);
});

it("asks again when the password was not accepted, and sends the same request again", async () => {
  const { sent, stepUp } = await page(kept, [{ stepUp: "required", risk: "danger" }, { summary: "Started.", job: "j2" }]);
  await click(button());
  await confirmWithPassword();
  expect(document.querySelector('dialog [role="alert"]')?.textContent).toBe(en.stepRefused);
  await confirmWithPassword();
  expect(stepUp).toHaveBeenCalledTimes(2);
  expect(sent()).toHaveLength(2);
  expect(sent()[1][0]).toEqual(sent()[0][0]);
  expect(openJob).toHaveBeenCalledExactlyOnceWith("j2");
});

it.each([
  ["stale_confirmation", text.stale], ["rollback_disabled", text.disabled], ["conflict", text.conflict],
])("after %s nothing is sent again until the node was checked", async (code, line) => {
  const newer = { ...kept, installed: { id: "0.9.14-c", version: "0.9.14" }, previous: kept.installed };
  const { sent } = await page([kept, newer], [new AdminAnswerError("x", 409, false, code)]);
  await click(button());
  await confirmWithPassword();
  expect(section()?.querySelector('[role="status"]')?.textContent).toBe(line);
  expect(button()?.disabled).toBe(true);
  expect(sent()).toHaveLength(1);
  await click(host.querySelector('[data-ask-id="updates.rollback-check"]'));
  expect(section()?.textContent).toContain(text.offer("Primary", "0.9.14", "0.9.13"));
  expect(button()?.disabled).toBe(false);
});

it("reads the offer with care", () => {
  expect(parseRollbackOffer({})).toBeNull();
  expect(parseRollbackOffer(null)).toBeNull();
  expect(rollbackView(parseRollbackOffer({ rollback: "?" })!)).toBe("unknown");
  expect(rollbackView(parseRollbackOffer({ rollback: { ...kept, installed: { id: "" } } })!)).toBe("unknown");
  expect(parseRollbackOffer({ rollback: { ...kept, model_loads: undefined } })!.modelLoads).toBe(true);
  expect(versionNames({ id: "a", version: "1" }, { id: "b", version: "1" })).toEqual(["a", "b"]);
});

type Sent = { type: string; action?: string; inputs?: unknown; stepUp?: string };

/** The whole Updates page over the real transport: `answers` are the primary's to each `admin/run`. */
async function updates(...answers: [number, unknown][]) {
  const ids = ["update.check", "update.run", "update.restart", "update.roll", "update.rollback", "update.full"];
  const actions = Object.fromEntries(ids.map(id => [id, POLICY.adminActions.actions[id]]));
  const sent: Sent[] = [];
  const transport = await connectAdmin(async msg => {
    const asked = msg as Sent;
    if (asked.type === "admin/nodes") return { status: 200, body: { primary: "n", nodes: [{ id: "n", name: "Primary" }, { id: "m", name: "Second" }] } };
    if (asked.type === "admin/catalogue") return { status: 200, body: { actions } };
    if (asked.type === "admin/pick") return { status: 200, body: { items: ["n", "m"] } };
    if (asked.type === "admin/stepUp") return { status: 200, body: { token: "token" } };
    if (asked.type !== "admin/run") return { status: 200, body: {} };
    sent.push(asked);
    const [status, body] = answers.shift() ?? [500, {}];
    return { status, body };
  }, true);
  await act(async () => root.render(
    <AdminPage area="updates" node={transport.nodes[0]} transport={transport} session={admin} openJob={openJob} />));
  return () => sent.map(({ action, inputs }) => ({ action, inputs }));
}

/** The primary's answer to an action that it ran or started. */
const done = (result: { summary: string; job?: string }) => ({ ok: true, result, ...(result.job && { job: result.job }) });
const submitOf = (action: string) => host.querySelector(`button[data-admin-control="${action}"]`);
const form = (action: string) => submitOf(action)!.closest("section")!;
const press = (action: string) => click(submitOf(action));
const answered = (action: string, role = "status") => [...form(action).querySelectorAll(`[role="${role}"]`)].map(line => line.textContent).join("\n");
const confirmDialog = () => click(document.querySelector("dialog .dialog-buttons button:last-child"));

async function choose(action: string, value: string) {
  const field = form(action).querySelector("select")!;
  await act(async () => {
    field.value = value;
    field.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

it("looks for an update at once and applies it only after the question (#6909)", async () => {
  const sent = await updates([200, done({ summary: "Release 0.9.13 available (installed 0.9.12)." })], [200, done({ summary: "Started.", job: "j1" })]);
  await press("update.check");
  expect(document.querySelector("dialog")).toBeNull();
  expect(answered("update.check")).toBe("Release 0.9.13 available (installed 0.9.12).");

  await press("update.run");
  expect(document.querySelector("dialog")!.textContent).toContain(en.disconnect("Primary"));
  await click(inDialog(en.cancel));
  expect(sent()).toEqual([{ action: "update.check", inputs: {} }]);

  await press("update.run");
  await confirmDialog();
  expect(sent().slice(1)).toEqual([{ action: "update.run", inputs: {} }]);
  expect(openJob).toHaveBeenCalledExactlyOnceWith("j1");
});

it.each(["server", "web", "bridges"])("restarts the %s group that was chosen and no other (#6909)", async which => {
  const sent = await updates([200, done({ summary: "Started.", job: "j2" })]);
  await press("update.restart");
  expect(answered("update.restart", "alert")).toContain(en.fieldCheck);
  expect(document.querySelector("dialog")).toBeNull();
  await choose("update.restart", which);
  await press("update.restart");
  await confirmDialog();
  expect(sent()).toEqual([{ action: "update.restart", inputs: { which } }]);
  expect(openJob).toHaveBeenCalledExactlyOnceWith("j2");
});

it("rolls an update out to the node that was chosen, after the question (#6909)", async () => {
  const sent = await updates([200, done({ summary: "Started.", job: "j3" })]);
  const choices = [...form("update.roll").querySelectorAll<HTMLLabelElement>("fieldset label")];
  expect(choices).toHaveLength(2);
  await click(choices.find(choice => choice.textContent!.includes("Second"))!.querySelector("input"));
  await press("update.roll");
  expect(sent()).toEqual([]);
  await confirmDialog();
  expect(sent()).toEqual([{ action: "update.roll", inputs: { nodes: ["m"] } }]);
  expect(openJob).toHaveBeenCalledExactlyOnceWith("j3");
});

it("says what to type for a full update (#6909)", async () => {
  await updates([200, done({ summary: "ragon-admin node provision --all" })]);
  await click(form("update.full").querySelector('input[type="checkbox"]'));
  await press("update.full");
  expect(answered("update.full")).toBe("ragon-admin node provision --all");
});

it.each([
  ["the node refused", [200, { ok: false, result: { ok: false, refused: "busy", summary: "An update is running on this node." } }]],
  ["the request failed", [500, {}]],
] as const)("keeps an update that %s on the page as not done (#6909)", async (_name, answer) => {
  await updates([...answer] as [number, unknown]);
  await press("update.run");
  await confirmDialog();
  expect(answered("update.run", "alert")).toBe(`${en.failed} ${en.notDone}`);
  expect(openJob).not.toHaveBeenCalled();
});
