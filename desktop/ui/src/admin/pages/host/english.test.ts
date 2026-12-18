import { afterEach, describe, expect, it } from "vitest";
import { setAdminLocale } from "../../../i18n";
import { hostActionHelp, hostFieldHelp, hostText } from "./english";

afterEach(() => setAdminLocale("en"));

describe("hostText strings", () => {
  it("returns the English source for plain labels", () => {
    expect(hostText.title).toBe("Host health and diagnostics");
    expect(hostText.fixButton).toBe("Fix");
    expect(hostText.stateFail).toBe("Needs attention");
    expect(hostText.unavailable).toBe("Host diagnostics are unavailable on this node.");
  });

  it("keeps the table column labels distinct", () => {
    const columns = [hostText.columnCheck, hostText.columnStatus, hostText.columnDetails, hostText.columnAction];
    expect(new Set(columns).size).toBe(columns.length);
  });
});

describe("hostText formatters", () => {
  it("fills node names into messages", () => {
    expect(hostText.allChecksOk("node-a")).toBe("Every health check passed on node-a.");
    expect(hostText.attentionCount(3, "node-a")).toBe("3 check(s) need attention on node-a.");
    expect(hostText.setupEffect("node-b")).toContain("on node-b.");
    expect(hostText.bundleEffect("node-b")).toContain("on node-b");
  });

  it("fills counts, identifiers and file names", () => {
    expect(hostText.passedChecks(7)).toBe("Passed checks (7)");
    expect(hostText.bundleRunning("job-1")).toBe("Support bundle job job-1 is running…");
    expect(hostText.bundleReady("bundle.zip")).toBe("Support bundle ready: bundle.zip");
    expect(hostText.bundleSaved("bundle.zip")).toBe("Saved bundle.zip to this machine.");
  });

  it("joins an action and a title for the fix label", () => {
    expect(hostText.fixLabel("Fix", "Disk space")).toBe("Fix Disk space");
  });
});

describe("help tables", () => {
  it("documents every host action with a non-empty sentence", () => {
    const keys = Object.keys(hostActionHelp);
    expect(keys).toEqual(
      expect.arrayContaining(["host.check", "host.setup", "host.root-helper.status", "host.root-helper.install", "host.root-helper.remove", "diag.bundle"]),
    );
    for (const key of keys) {
      expect(hostActionHelp[key]?.endsWith(".")).toBe(true);
    }
  });

  it("documents the bundle node field", () => {
    expect(hostFieldHelp["diag.bundle.node"]).toBe("The target node whose scrubbed diagnostic bundle is collected.");
    expect(hostFieldHelp["missing"]).toBeUndefined();
  });
});
