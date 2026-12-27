// @vitest-environment happy-dom
// The Power page, driven the way a person drives it: tick Force, click Reboot or Shut down, confirm with the password.
// Everything from the click to the request is real; only the node's answers are a stand-in transport.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { mockPrimary, type Action, type AdminTransport, type Job, type Request, type Result, type StepUpRequired } from "../../transport";
import { PowerPage } from "./PowerPage";
import { powerText } from "./text";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const node = { id: "n1", name: "attic", state: "online" as const };
const session = { signedIn: true, role: "admin", accounts: true, local: false, reachable: true, user: "sample", apiKey: false };
const action = (id: string, risk: Action["risk"]): Action => ({
  id, area: "services", label: id === "node.reboot" ? "Reboot" : id === "node.shutdown" ? "Shut down" : id, risk, inputs: {},
  effect: (name, inputs) => `${id} ${name} ${JSON.stringify(inputs)}`, command: () => id,
});
const running: Job = { id: "j1", node: "n1", label: "x", state: "running", log: [] };

/** A node whose root helper offers the power verb; `runs` is what the page sent, `proofs` the passwords it presented. */
function fakeNode(jobs: Job[]) {
  const runs: Request[] = [];
  const proofs: string[] = [];
  const opened: string[] = [];
  const base = mockPrimary();
  const transport: AdminTransport = {
    ...base,
    nodes: [node], primary: node.id,
    catalogue: () => [action("host.root-helper.status", "read"), action("node.reboot", "danger"), action("node.shutdown", "danger")],
    read: async () => ({ installed: true, safe: true, current: true, works: true, verbs: ["power"] }),
    runningJobs: async () => jobs,
    stepUp: async (_request, proof) => { proofs.push(proof); return "token"; },
    async run(request, token): Promise<Result | StepUpRequired> {
      runs.push(request);
      if (!token) return { stepUp: "required", risk: "danger" };
      return { summary: "sent", job: "job-9" } as Result;
    },
  };
  return { transport, runs, proofs, opened };
}

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.body.appendChild(document.createElement("div")); root = createRoot(host); });
afterEach(() => { act(() => root.unmount()); host.remove(); document.body.innerHTML = ""; });

const settle = async () => { await act(async () => { await new Promise(done => setTimeout(done, 0)); }); };
async function mount(jobs: Job[]) {
  const fake = fakeNode(jobs);
  await act(async () => { root.render(<PowerPage node={node} session={session} transport={fake.transport} openJob={id => fake.opened.push(id)} />); });
  await settle();
  return fake;
}
const control = (name: string) => document.querySelector<HTMLElement>(`[data-admin-control="${name}"]`)!;
async function click(element: HTMLElement) { await act(async () => { element.click(); }); await settle(); }
async function type(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
async function confirmWithPassword(word: string) {
  await type(document.querySelector<HTMLInputElement>('input[type="password"]')!, word);
  const submit = [...document.querySelectorAll<HTMLButtonElement>(".dialog-buttons button")].at(-1)!;
  await click(submit);
}

describe("the Power page buttons (tracker #3410, #3412, #3408)", () => {
  it("Reboot asks for the password, then sends node.reboot with force off", async () => {
    const fake = await mount([]);
    await click(control("power.reboot"));
    expect(fake.runs).toEqual([]);
    await confirmWithPassword("pw");
    expect(fake.proofs).toEqual(["pw"]);
    expect(fake.runs).toEqual([{ node: "n1", action: "node.reboot", inputs: { name: "n1", force: false } }]);
    expect(fake.runs[0].action).not.toBe("node.shutdown");
    expect(document.body.textContent).toContain(powerText.done(powerText.reboot, "n1"));
    expect(fake.opened).toEqual(["job-9"]);
  });

  it("Shut down sends node.shutdown, not the reboot", async () => {
    const fake = await mount([]);
    await click(control("power.shutdown"));
    await confirmWithPassword("pw");
    expect(fake.runs).toEqual([{ node: "n1", action: "node.shutdown", inputs: { name: "n1", force: false } }]);
    expect(document.body.textContent).toContain(powerText.done(powerText.shutdown, "n1"));
  });

  it("refuses a power cut while a job runs, and sends nothing, until Force is ticked", async () => {
    const fake = await mount([running]);
    for (const name of ["power.reboot", "power.shutdown"]) {
      await click(control(name));
      expect(document.body.textContent).toContain(powerText.refused(1, "n1"));
      expect(document.querySelector('input[type="password"]')).toBeNull();
    }
    expect(fake.runs).toEqual([]);
    await click(control("power.force"));
    expect(document.body.textContent).toContain(powerText.forceNote);
    await click(control("power.shutdown"));
    await confirmWithPassword("pw");
    expect(fake.runs).toEqual([{ node: "n1", action: "node.shutdown", inputs: { name: "n1", force: true } }]);
    // Untick: the refusal is back and nothing more is sent.
    await click(control("power.force"));
    await click(control("power.reboot"));
    expect(document.body.textContent).toContain(powerText.refused(1, "n1"));
    expect(fake.runs).toHaveLength(1);
  });
});
