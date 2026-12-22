// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as bridge from "./bridge";
import { CloudTaskView, cloudStatusLabel, diffCounts } from "./CloudTaskView";
import { NewThreadOptions, type NewThreadChoice } from "./WorktreeControls";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  vi.restoreAllMocks();
  act(() => root.unmount());
  host.remove();
});

const SAMPLE_DIFF = [
  "diff --git a/src/remote.ts b/src/remote.ts",
  "--- a/src/remote.ts",
  "+++ b/src/remote.ts",
  "@@ -1,2 +1,3 @@",
  " export const ok = true;",
  "-export const place = 'local';",
  "+export const place = 'cloud';",
  "+export const branch = 'release/0.9.12';",
].join("\n");

describe("CloudTaskView and cloud NewThreadOptions", () => {
  it("computes diff file and line counts accurately", () => {
    expect(cloudStatusLabel("pending")).toBe("Pending");
    expect(cloudStatusLabel("in_progress")).toBe("Running");
    expect(cloudStatusLabel("completed")).toBe("Completed");
    expect(cloudStatusLabel("failed")).toBe("Failed");
    expect(diffCounts(SAMPLE_DIFF)).toEqual({
      files: 1,
      added: 2,
      removed: 1,
      paths: ["src/remote.ts"],
    });
  });

  it("lets the user pick a cloud environment and branch in NewThreadOptions", () => {
    let latest: NewThreadChoice = {
      mode: "cloud",
      base: "main",
      withChanges: true,
      environment: null,
      cloudEnvironment: { id: "env_a", label: "Alpha Cloud" },
    };
    const onChange = vi.fn((next: NewThreadChoice) => {
      latest = next;
    });
    act(() =>
      root.render(
        <NewThreadOptions
          hideMode
          choice={latest}
          onChange={onChange}
          branches={{ current: "main", branches: ["main", "feature/cloud"] }}
          environments={[]}
          cloudEnvironments={[
            { id: "env_a", label: "Alpha Cloud" },
            { id: "env_b", label: "Beta Cloud" },
          ]}
        />,
      ),
    );

    const envSelect = host.querySelector('select[aria-label="Cloud environment"]') as HTMLSelectElement;
    const branchInput = host.querySelector('input[aria-label="Branch"]') as HTMLInputElement;
    expect(envSelect.value).toBe("env_a");
    // The current local branch is only the starting text: any branch of the environment's repository goes.
    expect(branchInput.value).toBe("main");

    act(() => {
      envSelect.value = "env_b";
      envSelect.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(latest.cloudEnvironment).toEqual({ id: "env_b", label: "Beta Cloud" });

    act(() => {
      // React tracks the value through the element's own setter.
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(branchInput, "only-in-the-cloud");
      branchInput.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(latest.cloudBranch).toBe("only-in-the-cloud");
    // The worktree's base is a separate choice and is left alone.
    expect(latest.base).toBe("main");
  });

  it("follows cloud task status and renders the resulting unified diff", async () => {
    const initial: bridge.CloudTaskSnapshot = {
      id: "task_cloud_1",
      environmentId: "env_b",
      environmentLabel: "Beta Cloud",
      branch: "feature/cloud",
      prompt: "Switch place to cloud",
      title: "Switch place to cloud",
      status: "in_progress",
      assistantMessages: [],
      diff: "",
      error: null,
    };
    const finished: bridge.CloudTaskSnapshot = {
      ...initial,
      status: "completed",
      assistantMessages: ["Updated `src/remote.ts` in Beta Cloud."],
      diff: SAMPLE_DIFF,
    };

    const taskSpy = vi.spyOn(bridge.cloud, "task").mockResolvedValueOnce(finished);
    let current = initial;
    const rerender = (snap: bridge.CloudTaskSnapshot) => {
      current = snap;
      root.render(
        <CloudTaskView
          task={current}
          onUpdate={(next) => act(() => rerender(next))}
          onNewChat={vi.fn()}
          notice={vi.fn()}
        />,
      );
    };

    await act(async () => {
      rerender(initial);
    });
    expect(taskSpy).toHaveBeenCalledTimes(1);
    expect(host.querySelector('[aria-label="Cloud task status"]')?.textContent).toBe("Completed");
    expect(host.textContent).toContain("Cloud: Beta Cloud");
    expect(host.textContent).toContain("feature/cloud");
    expect(host.textContent).toContain("Updated src/remote.ts in Beta Cloud.");
    const diffRegion = host.querySelector('[aria-label="Resulting diff"]');
    expect(diffRegion?.textContent).toContain("1 file · +2 −1");
    expect(diffRegion?.textContent).toContain("src/remote.ts");
    expect(diffRegion?.textContent).toContain("+export const place = 'cloud';");
  });
});
