import { describe, expect, it } from "vitest";
import type { AdminTransport, Request, Result, StepUpRequired } from "../../transport";
import { labsEn, mockLabs, parseSwitches, transportLabs } from "./labsSource";

const row = { name: "sample_switch", on: true, effect: "Does a thing.", rollback: "Switch it off." };

interface Fake {
  transport: AdminTransport;
  reads: { node: string; action: string }[];
  runs: Request[];
}

function fake(answer: Result | StepUpRequired | object, picks?: string[]): Fake {
  const reads: Fake["reads"] = [];
  const runs: Request[] = [];
  const partial: Partial<AdminTransport> = {
    async read(node, action) { reads.push({ node, action }); return { switches: [row] }; },
    async run(request) { runs.push(request); return answer as Result | StepUpRequired; },
  };
  if (picks) partial.fetchPicks = async () => picks;
  return { transport: partial as AdminTransport, reads, runs };
}

describe("parseSwitches", () => {
  it("keeps only the known fields", () => {
    expect(parseSwitches({ switches: [{ ...row, extra: 1 }] })).toEqual([row]);
  });
  it("accepts an empty list", () => {
    expect(parseSwitches({ switches: [] })).toEqual([]);
  });
  it("refuses malformed answers", () => {
    expect(() => parseSwitches(null)).toThrow("labs");
    expect(() => parseSwitches({})).toThrow("labs");
    expect(() => parseSwitches({ switches: "x" })).toThrow("labs");
    expect(() => parseSwitches({ switches: [{ ...row, on: "yes" }] })).toThrow("labs");
    expect(() => parseSwitches({ switches: [{ name: "a" }] })).toThrow("labs");
  });
});

describe("transportLabs", () => {
  it("lists through labs.list on the node", async () => {
    const f = fake({ ok: true, summary: "x" });
    expect(await transportLabs(f.transport, "node-a").list()).toEqual([row]);
    expect(f.reads).toEqual([{ node: "node-a", action: "labs.list" }]);
  });
  it("sets a switch and returns the summary", async () => {
    const f = fake({ ok: true, summary: "Done" });
    expect(await transportLabs(f.transport, "node-a").set("sample_switch", true)).toBe("Done");
    expect(f.runs).toEqual([{ node: "node-a", action: "labs.set", inputs: { switch: "sample_switch", on: true } }]);
  });
  it("refuses a name outside the fetched picks without running", async () => {
    const f = fake({ ok: true, summary: "Done" }, ["other"]);
    await expect(transportLabs(f.transport, "n").set("sample_switch", true)).rejects.toThrow(labsEn.failed);
    expect(f.runs).toHaveLength(0);
  });
  it("allows a name inside the fetched picks", async () => {
    const f = fake({ ok: true, summary: "Done" }, ["sample_switch"]);
    expect(await transportLabs(f.transport, "n").set("sample_switch", false)).toBe("Done");
  });
  it.each([
    { stepUp: true },
    { ok: false, summary: "x" },
    { ok: true, greyed: true, summary: "x" },
    { ok: true, refused: "no", summary: "x" },
  ])("treats %j as a failure", async answer => {
    const f = fake(answer);
    await expect(transportLabs(f.transport, "n").set("sample_switch", true)).rejects.toThrow(labsEn.failed);
  });
});

describe("mockLabs", () => {
  it("starts with the sidecar off and toggles it", async () => {
    const src = mockLabs();
    expect(await src.list()).toEqual([
      { name: "diffusion_sidecar", on: false, effect: labsEn.diffusionEffect, rollback: labsEn.diffusionRollback },
    ]);
    expect(await src.set("diffusion_sidecar", true)).toBe(labsEn.on);
    expect((await src.list())[0].on).toBe(true);
    expect(await src.set("diffusion_sidecar", false)).toBe(labsEn.off);
  });
  it("refuses an unknown switch", async () => {
    await expect(mockLabs().set("nope", true)).rejects.toThrow(labsEn.failed);
  });
});
