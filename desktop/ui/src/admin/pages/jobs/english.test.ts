import { describe, expect, it } from "vitest";
import { jobsText } from "./english";

describe("jobsText plain strings", () => {
  it("returns the English title, filters and column headings", () => {
    expect(jobsText.title).toBe("Jobs");
    expect(jobsText.filterAll).toBe("All jobs");
    expect(jobsText.filterActive).toBe("Active");
    expect(jobsText.filterCompleted).toBe("Completed");
    expect(jobsText.colStarted).toBe("Started (UTC)");
    expect(jobsText.colOutcome).toBe("Progress / Result");
  });

  it("has a non-empty string for every top-level plain entry", () => {
    const plain = Object.entries(jobsText).filter(([, value]) => typeof value === "string");
    expect(plain.length).toBeGreaterThan(30);
    for (const [key, value] of plain) {
      expect(value, key).not.toBe("");
    }
  });

  it("keeps the empty, error and cancel messages", () => {
    expect(jobsText.emptyNode).toBe("No jobs for this node.");
    expect(jobsText.emptyFiltered).toBe("No jobs match the selected filter.");
    expect(jobsText.loadFailed).toBe("The job inventory could not be refreshed.");
    expect(jobsText.cancelFailed).toBe("The job could not be cancelled.");
    expect(jobsText.retryFailed).toBe("The job could not be restarted.");
    expect(jobsText.noCancelReason).toContain("cannot be cancelled");
  });
});

describe("jobsText states", () => {
  it("names every job state", () => {
    expect(jobsText.states).toEqual({
      queued: "Queued",
      running: "Running",
      cancelling: "Cancelling…",
      done: "Completed",
      failed: "Failed",
      cancelled: "Cancelled",
      interrupted: "Interrupted",
      unknown: "Unknown",
    });
  });
});

describe("jobsText formatters", () => {
  it("formats the scope label with the node name", () => {
    expect(jobsText.scopeNode("node-a")).toBe("Selected node (node-a)");
  });

  it("formats the drawer heading with label and node", () => {
    expect(jobsText.headingOnNode("Back up now", "node-b")).toBe("Back up now on node-b");
  });

  it("formats progress with and without a stage", () => {
    expect(jobsText.progressText(40)).toBe("40%");
    expect(jobsText.progressText(75, "uploading")).toBe("75% · uploading");
    expect(jobsText.progressText(0, "")).toBe("0%");
  });
});

describe("jobsText actionNames", () => {
  const names: Readonly<Record<string, string>> = jobsText.actionNames;

  it("maps known action ids to labels", () => {
    expect(names["backup.now"]).toBe("Back up now");
    expect(names["server.restart"]).toBe("Restart server");
    expect(names["swe-bench.run"]).toBe("Run SWE-bench evaluation");
  });

  it("returns undefined for an unknown action id", () => {
    expect(names["no.such.action"]).toBeUndefined();
  });

  it("gives every action a non-empty label", () => {
    const entries = Object.entries(names);
    expect(entries.length).toBeGreaterThan(30);
    for (const [id, label] of entries) {
      expect(label, id).toMatch(/\S/);
    }
  });
});
