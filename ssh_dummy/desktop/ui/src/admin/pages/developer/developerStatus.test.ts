import { describe, expect, it } from "vitest";
import type { AdminTransport, NodeInfo } from "../../transport";
import { capabilityFromNode, loadSweBenchStatus, nodeSourceCapability } from "./developer";
import { developerText } from "./english";

const fake = (run: (request: unknown) => Promise<unknown>) => ({ run }) as unknown as AdminTransport;

describe("loadSweBenchStatus", () => {
  it("asks swe-bench.status of the named node and reads the fields", async () => {
    const seen: unknown[] = [];
    const status = await loadSweBenchStatus(fake(async request => {
      seen.push(request);
      return {
        summary: "ok",
        fields: {
          runs: ["r1", "", 5, "x".repeat(257), "r2"],
          lists: ["a"], files: "nope", images: ["i"],
          validatedCount: 4.9, rejectedCount: -3, smokePassed: true, harnessVersion: "1.2",
        },
      };
    }), "n1");
    expect(seen).toEqual([{ node: "n1", action: "swe-bench.status", inputs: {} }]);
    expect(status).toEqual({
      runs: ["r1", "r2"], lists: ["a"], files: [], images: ["i"],
      validatedCount: 4, rejectedCount: 0, smokePassed: true, harnessVersion: "1.2",
      summary: "ok", greyedReason: null,
    });
  });

  it("defaults malformed fields: no object, non-true smoke, empty or non-string version", async () => {
    const bare = await loadSweBenchStatus(fake(async () => ({ summary: "", fields: [1] })), "n");
    expect(bare).toMatchObject({ runs: [], validatedCount: 0, smokePassed: false, harnessVersion: null, summary: "" });
    const odd = await loadSweBenchStatus(fake(async () => ({
      summary: "s", fields: { smokePassed: "true", harnessVersion: "", validatedCount: "3" },
    })), "n");
    expect(odd).toMatchObject({ smokePassed: false, harnessVersion: null, validatedCount: 0 });
  });

  it("carries a greyed answer's reason and keeps the lists empty", async () => {
    const status = await loadSweBenchStatus(fake(async () => ({
      greyed: true, summary: "No source here", fields: { runs: ["r"] },
    })), "n");
    expect(status.greyedReason).toBe("No source here");
    expect(status.summary).toBe("No source here");
    expect(status.runs).toEqual([]);
  });

  it("reads a step-up demand or a thrown error as unavailable, never as an error", async () => {
    const stepUp = await loadSweBenchStatus(fake(async () => ({ stepUp: "required", risk: "risky" })), "n");
    expect(stepUp.summary).toBe(developerText.statusUnavailable);
    expect(stepUp.greyedReason).toBeNull();
    const failed = await loadSweBenchStatus(fake(async () => { throw new Error("offline"); }), "n");
    expect(failed.summary).toBe(developerText.statusUnavailable);
    expect(failed.smokePassed).toBe(false);
  });
});

describe("capabilityFromNode / nodeSourceCapability", () => {
  it("fails closed without a node or without a boolean answer", () => {
    expect(capabilityFromNode(null)).toBeNull();
    expect(capabilityFromNode(undefined)).toBeNull();
    expect(capabilityFromNode({} as never)).toBeNull();
    expect(capabilityFromNode({ hasSource: "yes" } as never)).toBeNull();
    expect(capabilityFromNode({ sources: { codex: true } } as never)).toBeNull();
    expect(capabilityFromNode({ hasSource: true, sources: null } as never)).toBeNull();
  });

  it("scopes by sources, which win over hasSource, and falls back to hasSource for both", () => {
    expect(capabilityFromNode({ hasSource: false, sources: { codex: false, desktop: true } } as never))
      .toEqual({ hasSource: true, codex: false, desktop: true });
    expect(capabilityFromNode({ hasSource: true, sources: { codex: false, desktop: false } } as never))
      .toEqual({ hasSource: false, codex: false, desktop: false });
    expect(capabilityFromNode({ hasSource: true } as never)).toEqual({ hasSource: true, codex: true, desktop: true });
    expect(capabilityFromNode({ hasSource: false } as never)).toEqual({ hasSource: false, codex: false, desktop: false });
  });

  it("prefers the transport's own answer over the node record", () => {
    const node = { id: "n1", hasSource: false } as unknown as NodeInfo;
    const own = { hasSource: true, codex: true, desktop: false };
    const asked: string[] = [];
    const transport = { sourceCapability: (id: string) => { asked.push(id); return own; } } as unknown as AdminTransport;
    expect(nodeSourceCapability(transport, node)).toBe(own);
    expect(asked).toEqual(["n1"]);
    expect(nodeSourceCapability({} as AdminTransport, node)).toEqual({ hasSource: false, codex: false, desktop: false });
  });
});
