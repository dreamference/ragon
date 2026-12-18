import { describe, expect, it } from "vitest";
import { forgeText } from "./english";

describe("forgeText static strings", () => {
  it("returns English text for plain keys", () => {
    expect(forgeText.title).toBe("Forge");
    expect(forgeText.onRunning).toBe("On · Running");
    expect(forgeText.offStopped).toBe("Off · Stopped");
    expect(forgeText.turnOn).toBe("Turn on Forge");
  });

  it("keeps every plain entry a non-empty string", () => {
    const entries = Object.entries(forgeText).filter(([, value]) => typeof value === "string");
    expect(entries.length).toBeGreaterThan(40);
    for (const [, value] of entries) expect(String(value).length).toBeGreaterThan(0);
  });
});

describe("forgeText formatters", () => {
  it("names the record when mirroring and omits it otherwise", () => {
    expect(forgeText.roleMirror("node-a")).toBe("Read-only mirror of node-a");
    expect(forgeText.roleMirror(null)).toBe("Read-only mirror");
    expect(forgeText.roleMirror("")).toBe("Read-only mirror");
  });

  it("interpolates counts, nodes and tags", () => {
    expect(forgeText.mirrorHeld(3)).toBe("3 branch(es) held for review");
    expect(forgeText.repositoryTags("demo", "private, mirror")).toBe("demo (private, mirror)");
    expect(forgeText.openForge("node-b")).toBe("Open forge administration on node-b");
    expect(forgeText.backupSentTo("node-a, node-b")).toBe("Sent to node-a, node-b");
    expect(forgeText.backupHeld("set-1")).toBe("Newest backup held here: set-1");
  });

  it("describes the lifecycle effects per node", () => {
    expect(forgeText.turnOnEffect("node-c")).toBe("Start Forge on node-c and enable its service units.");
    expect(forgeText.turnOffEffect("node-c")).toContain("Stop Forge on node-c");
    expect(forgeText.turnOffEffect("node-c")).toContain("Repository data stays on disk.");
  });

  it("formats storage sizes and alarms", () => {
    expect(forgeText.storageBudget("5")).toBe("5 GB budget");
    expect(forgeText.storageFreeGb("12.5")).toBe("12.5 GB free");
    expect(forgeText.alarmRepositories("1.2")).toBe("Repositories use 1.2 GB, above the 1 GB alarm.");
    expect(forgeText.alarmBudget("6", "5")).toBe("Forge uses 6 GB, above its 5 GB budget.");
  });

  it("formats each byte unit", () => {
    expect(forgeText.bytesGb("1.0")).toBe("1.0 GB");
    expect(forgeText.bytesMb("20")).toBe("20 MB");
    expect(forgeText.bytesKb("3")).toBe("3 KB");
    expect(forgeText.bytesB("7")).toBe("7 B");
  });
});
