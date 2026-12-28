// @vitest-environment happy-dom
// The form of an automation in Scheduled (`[features] scheduled_view`).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AutomationForm, type AutomationFormProps } from "./AutomationForm";
import { resolveAutomationPermissions } from "./automations";
import { sampleAutomation } from "./automationsamples";
import * as bridge from "./bridge";
import * as rrule from "./rrule";

// Wrapped so that the calls can be counted; every function stays the real one.
vi.mock("./rrule", { spy: true });

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let box: HTMLDivElement;
beforeEach(() => {
  box = document.body.appendChild(document.createElement("div"));
  root = createRoot(box);
});
afterEach(() => {
  act(() => root.unmount());
  box.remove();
  vi.restoreAllMocks();
});

const field = (label: string) => box.querySelector(`[aria-label="${label}"]`) as HTMLInputElement;
const button = (text: string) => [...box.querySelectorAll("button")].find((entry) => entry.textContent === text)!;
function type(label: string, value: string) {
  const input = field(label);
  const proto = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : input instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event(input instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}
function show(over: Partial<AutomationFormProps> = {}) {
  const props: AutomationFormProps = {
    editing: null, machine: "node-a", projects: ["/work/app", "/work/lib"], defaultProject: "/work/app", permissions: resolveAutomationPermissions({}),
    timezone: "UTC", nowMs: Date.parse("2026-06-01T08:00:00Z"), onCancel: vi.fn(), onSaved: vi.fn(), notice: vi.fn(), ...over,
  };
  act(() => root.render(<AutomationForm {...props} />));
  return props;
}

describe("a new automation", () => {
  it("shows the next five runs and the permissions, and saves what was filled in", async () => {
    const saved = sampleAutomation({ id: "deps" });
    const create = vi.spyOn(bridge.automations, "create").mockResolvedValue({ automation: saved });
    const props = show();
    expect(box.textContent).toContain("Next 5 runs (UTC):");
    expect(box.textContent).toContain("2026-06-01T09:00:00Z");
    expect(box.textContent).toContain("workspace-write (network off)");
    expect(button("Create automation").disabled).toBe(true);
    type("Automation name", "Deps");
    type("Automation prompt", "Look for old crates.");
    type("Schedule preset", "weekdays");
    type("Hour", "7");
    await act(async () => button("Create automation").click());
    expect(create).toHaveBeenCalledTimes(1);
    const [body, place] = create.mock.calls[0];
    expect(body).toMatchObject({
      kind: "cron", name: "Deps", prompt: "Look for old crates.", status: "ACTIVE", rrule: "RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR;BYHOUR=7;BYMINUTE=0",
      cwds: ["/work/app"], sidecar: { run_in: "worktree", notify: "findings", node: "node-a" },
    });
    expect(body).not.toHaveProperty("model");
    expect(place).toEqual({ machine: "node-a", owner: "node-a" });
    expect(props.onSaved).toHaveBeenCalledWith(saved);
  });

  it("does not save a rule it cannot read, and keeps the form when saving is refused", async () => {
    const create = vi.spyOn(bridge.automations, "create").mockRejectedValue(new Error("16 active cron automations on this machine is the limit"));
    const props = show();
    type("Automation name", "Deps");
    type("Automation prompt", "Look.");
    type("RRULE", "FREQ=DAILY;BYHOUR=99");
    expect(box.querySelector('[role="alert"]')?.textContent).toContain("Invalid RRULE");
    expect(button("Create automation").disabled).toBe(true);
    type("RRULE", "FREQ=DAILY;BYHOUR=6");
    await act(async () => button("Create automation").click());
    expect(create).toHaveBeenCalledTimes(1);
    expect(props.notice).toHaveBeenCalledTimes(1);
    expect(props.onSaved).not.toHaveBeenCalled();
    expect(field("Automation name").value).toBe("Deps");
    expect(button("Create automation").disabled).toBe(false);
  });

  it("warns at full access and when airgapped refuses it", () => {
    show({ permissions: resolveAutomationPermissions({ config: { sandbox_mode: "danger-full-access" }, airgappedOn: true }) });
    expect(box.textContent).toContain("Elevated risk");
    expect(box.textContent).toContain("full access is refused");
  });
});

describe("an automation that is there", () => {
  it("bug #6788: typing beside the rule does not work out its next runs again, a new rule does", () => {
    let now = Date.parse("2026-06-01T08:00:00Z");
    vi.spyOn(Date, "now").mockImplementation(() => (now += 1000));
    const preview = vi.spyOn(rrule, "previewRrule");
    const editing = sampleAutomation({ id: "pulse" });
    editing.file = { ...editing.file!, kind: "heartbeat", created_at: now, rrule: "FREQ=MINUTELY;BYHOUR=9" };
    show({ editing, nowMs: undefined });
    const before = preview.mock.calls.length;
    expect(before).toBeGreaterThan(0);
    type("Automation name", "Pulse");
    type("Automation prompt", "Look again.");
    expect(preview.mock.calls.length).toBe(before);
    now = Date.parse("2026-06-03T08:00:00Z");
    type("RRULE", "FREQ=MINUTELY;BYHOUR=10");
    expect(preview.mock.calls.length).toBeGreaterThan(before);
    expect(box.textContent).toContain("2026-06-03T10:00:00Z");
    expect(box.textContent).not.toContain("2026-06-01T10:00:00Z");
  });

  it("keeps its rule, goes to its owner, and an emptied model is cleared (#1264)", async () => {
    const editing = sampleAutomation({ id: "deps", owner: "node-b", foreign: true });
    editing.file = { ...editing.file!, model: "small", rrule: "FREQ=DAILY;BYHOUR=5" };
    const cleared = { ...editing, file: { ...editing.file!, model: null } };
    const patch = vi.spyOn(bridge.automations, "patch").mockResolvedValue({ automation: cleared });
    const props = show({ editing });
    expect(field("RRULE").value).toBe("FREQ=DAILY;BYHOUR=5");
    expect(box.querySelector('[aria-label="Owning machine"]')).toBeNull();
    expect(box.textContent).not.toContain("the default ones");
    type("Model", "");
    expect(box.textContent).toContain("the default ones");
    expect(box.textContent).not.toContain("keeps its model");
    await act(async () => button("Save automation").click());
    const [id, body, place] = patch.mock.calls[0];
    expect(id).toBe("deps");
    expect(body).toMatchObject({ rrule: "FREQ=DAILY;BYHOUR=5", model: null });
    expect(place).toEqual({ machine: "node-a", owner: "node-b" });
    expect(props.onSaved).toHaveBeenCalledWith(cleared);
  });

  it("does not call an emptied model saved when the computer that holds the task kept it (#1264)", async () => {
    const editing = sampleAutomation({ id: "deps", owner: "node-b", foreign: true });
    editing.file = { ...editing.file!, model: "small", reasoning_effort: "high" };
    // An older scheduler drops the null and answers with what it still has.
    const patch = vi.spyOn(bridge.automations, "patch").mockResolvedValue({ automation: editing });
    const props = show({ editing });
    type("Model", "");
    await act(async () => button("Save automation").click());
    expect(patch).toHaveBeenCalledTimes(1);
    expect(props.onSaved).not.toHaveBeenCalled();
    expect(props.notice).toHaveBeenCalledWith("node-b kept the model or the effort: its Ragon is older and needs an update before either can be emptied.");
    expect(button("Save automation").disabled).toBe(false);
  });
});
