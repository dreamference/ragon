import { describe, expect, it } from "vitest";

import { HELPER_INSTALL_COMMAND, mockRoot, resolveRootStep, rootMessage, runRootStep, verbLine, type RootState, type RootStepSpec } from "./rootFlow";
import { rootText } from "./text";

const step: RootStepSpec = { verb: "package", args: ["install", "nginx"], manual: "sudo apt-get install -y nginx" };

const calls = (t: ReturnType<typeof mockRoot>): string[] => t.calls;

describe("verbLine", () => {
  it("joins the verb and its arguments", () => {
    expect(verbLine(step)).toBe("package install nginx");
  });

  it("is the bare verb with no arguments", () => {
    expect(verbLine({ verb: "power", args: [], manual: "m" })).toBe("power");
  });
});

describe("resolveRootStep", () => {
  it("returns the helper line when the probe reports the helper with the matching verb", async () => {
    const t = mockRoot({ helper: true, verbs: ["power", "package"] });
    const state = await resolveRootStep(t, "node-1", step);
    expect(state).toEqual({ phase: "helper", line: "package install nginx" });
  });

  it("falls back to the manual step when the helper is absent", async () => {
    const t = mockRoot({ helper: false, verbs: ["package"] });
    const state = await resolveRootStep(t, "node-1", step);
    expect(state).toEqual({
      phase: "manual", install: HELPER_INSTALL_COMMAND, command: step.manual, missing: false,
    });
  });

  it("falls back to the manual step when the probe does not list the verb", async () => {
    const t = mockRoot({ helper: true, verbs: ["power"] });
    const state = await resolveRootStep(t, "node-1", step);
    expect(state).toEqual({
      phase: "manual", install: HELPER_INSTALL_COMMAND, command: step.manual, missing: false,
    });
  });

  it("falls back to the manual step and marks it missing again when the probe throws", async () => {
    const t = mockRoot({ helper: true, verbs: ["package"] });
    t.probe = async () => { throw new Error("no helper"); };
    const state = await resolveRootStep(t, "node-1", step, true);
    expect(state).toEqual({
      phase: "manual", install: HELPER_INSTALL_COMMAND, command: step.manual, missing: true,
    });
  });
});

describe("runRootStep", () => {
  it("runs the exact verb when the phone approval was accepted", async () => {
    const t = mockRoot({ helper: true, verbs: ["package"] });
    const approving = { seen: false, lines: [] as string[] };
    const approve = async (line: string, node: string) => {
      approving.lines.push([line, node].join("|"));
      return true;
    };
    const state = await runRootStep(t, "node-1", step, approve, () => { approving.seen = true; });
    expect(state).toEqual({ phase: "done", summary: rootText["admin.root.done"] });
    expect(approving.seen).toBe(true);
    expect(approving.lines).toEqual(["package install nginx|node-1"]);
    expect(calls(t)).toEqual(["package install nginx"]);
  });

  it("declines without running anything when the phone approval was declined", async () => {
    const t = mockRoot({ helper: true, verbs: ["package"] });
    const state = await runRootStep(t, "node-1", step, async () => false);
    expect(state).toEqual({ phase: "declined" });
    expect(calls(t)).toEqual([]);
  });

  it("reports failed when runRoot throws", async () => {
    const t = mockRoot({ helper: true, verbs: ["package"] });
    t.runRoot = async () => { throw new Error("boom"); };
    const state = await runRootStep(t, "node-1", step);
    expect(state).toEqual({ phase: "failed" });
  });

  it("reports failed when the phone approval itself throws", async () => {
    const t = mockRoot({ helper: true, verbs: ["package"] });
    const state = await runRootStep(t, "node-1", step, async () => { throw new Error("no phone"); });
    expect(state).toEqual({ phase: "failed" });
    expect(calls(t)).toEqual([]);
  });
});

describe("rootMessage", () => {
  it("covers every phase", () => {
    const states: Array<[RootState, string]> = [
      [{ phase: "probing" }, rootText["admin.root.probing"]],
      [{ phase: "helper", line: "package install nginx" }, rootText["admin.root.helper"]("package install nginx")],
      [{ phase: "manual", install: HELPER_INSTALL_COMMAND, command: step.manual, missing: false }, rootText["admin.root.manualIntro"]],
      [{ phase: "manual", install: HELPER_INSTALL_COMMAND, command: step.manual, missing: true }, rootText["admin.root.stillMissing"]],
      [{ phase: "approving" }, rootText["admin.root.approval"]],
      [{ phase: "done", summary: "rebooted" }, "rebooted"],
      [{ phase: "done", summary: "" }, rootText["admin.root.done"]],
      [{ phase: "declined" }, rootText["admin.root.declined"]],
      [{ phase: "failed" }, rootText["admin.root.failed"]],
    ];
    for (const [state, expected] of states) {
      expect(rootMessage(state)).toBe(expected);
    }
  });
});
