import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { RootBody } from "./RootStep";
import { HELPER_INSTALL_COMMAND, mockRoot, resolveRootStep, runRootStep, type RootStepSpec } from "./rootStep";

const step: RootStepSpec = { verb: "power", args: ["reboot"], manual: "sudo ragon-node-root power reboot" };
const noop = () => {};
const body = (state: Parameters<typeof RootBody>[0]["state"]) => render(h(RootBody, { state, check: noop, run: noop, close: noop }));

describe("T13 UI root path", () => {
  it("helper present: the dialog names the exact verb and runs it after confirm", async () => {
    const transport = mockRoot({ helper: true });
    const state = await resolveRootStep(transport, "n1", step);
    expect(state).toEqual({ phase: "helper", line: "power reboot" });
    expect(body(state)).toContain("runs as root through the node&#x27;s root helper: power reboot.");
    expect(transport.calls).toEqual(["probe"]);
    expect(await runRootStep(transport, "n1", step)).toMatchObject({ phase: "done" });
    expect(transport.calls).toEqual(["probe", "power reboot"]);
  });

  it("helper absent: shows the manual step with Check again and runs nothing", async () => {
    const transport = mockRoot({ helper: false });
    const state = await resolveRootStep(transport, "n1", step);
    expect(state.phase).toBe("manual");
    const html = body(state);
    expect(html).toContain(HELPER_INSTALL_COMMAND);
    expect(html).toContain(step.manual);
    expect(html).toContain("Check again");
    expect(html).not.toContain("Run as root");
    expect(transport.calls).toEqual(["probe"]);
  });

  it("Check again flips to the helper path once installed, and says so while missing", async () => {
    const transport = mockRoot({ helper: false });
    expect(body(await resolveRootStep(transport, "n1", step, true))).toContain("still not available");
    transport.helper = true;
    expect((await resolveRootStep(transport, "n1", step, true)).phase).toBe("helper");
  });

  it("a verb the helper does not list, or a failing probe, is the manual step", async () => {
    expect((await resolveRootStep(mockRoot({ helper: true, verbs: ["package"] }), "n1", step)).phase).toBe("manual");
    const broken = { ...mockRoot(), probe: async () => { throw new Error("x"); } };
    expect((await resolveRootStep(broken, "n1", step)).phase).toBe("manual");
  });

  it("the phone approval hook runs first; a decline runs nothing", async () => {
    const transport = mockRoot({ helper: true });
    const asked: string[] = [];
    let approving = 0;
    const no = await runRootStep(transport, "n1", step, async line => { asked.push(line); return false; }, () => approving++);
    expect(no).toEqual({ phase: "declined" });
    expect(transport.calls).toEqual([]);
    const yes = await runRootStep(transport, "n1", step, async () => true, () => approving++);
    expect(yes.phase).toBe("done");
    expect(asked).toEqual(["power reboot"]);
    expect(approving).toBe(2);
    expect(transport.calls).toEqual(["power reboot"]);
  });

  it("a transport failure is a failed step, and no state carries a password field", async () => {
    const failing = { ...mockRoot({ helper: true }), runRoot: async () => { throw new Error("x"); } };
    expect(await runRootStep(failing, "n1", step)).toEqual({ phase: "failed" });
    for (const state of [{ phase: "probing" }, { phase: "helper", line: "power reboot" }, { phase: "approving" },
      { phase: "manual", install: HELPER_INSTALL_COMMAND, command: step.manual, missing: false }] as const) {
      expect(body(state)).not.toMatch(/type="password"|<input/);
    }
  });
});
