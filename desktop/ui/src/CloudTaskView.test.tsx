// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as bridge from "./bridge";
import { CloudTaskView, cloudStatusLabel, diffCounts } from "./CloudTaskView";
import type { WorktreeLink } from "./prefs";
import { NewThreadOptions, WorktreeHeader, type NewThreadChoice } from "./WorktreeControls";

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

    vi.useFakeTimers();
    try {
      await act(async () => {
        rerender(initial);
      });
      await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
    } finally {
      vi.useRealTimers();
    }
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

  const RUNNING: bridge.CloudTaskSnapshot = {
    id: "task_cloud_2", environmentId: "env_b", environmentLabel: "Beta Cloud", branch: "main", prompt: "Fix it", title: "Fix it",
    status: "in_progress", assistantMessages: [], diff: "", error: null,
  };
  const refreshLine = () => host.querySelector('[aria-label="Cloud task refresh"]')?.textContent ?? null;

  it("says that it could not refresh while polls fail, and stops saying it once one works", async () => {
    vi.useFakeTimers();
    try {
      const notice = vi.fn();
      const poll = vi.spyOn(bridge.cloud, "task").mockRejectedValue(new Error("The primary node could not be reached."));
      await act(async () => root.render(<CloudTaskView task={RUNNING} onUpdate={vi.fn()} onNewChat={vi.fn()} notice={notice} />));
      await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
      expect(refreshLine()).toContain("Could not refresh this task: The primary node could not be reached.");
      expect(host.querySelector('[aria-label="Cloud task status"]')?.textContent).toBe("Running");
      // The polls go on, without a notice for each.
      poll.mockResolvedValue(RUNNING);
      await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
      expect(poll).toHaveBeenCalledTimes(2);
      expect(refreshLine()).toBeNull();
      expect(notice).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("an answer that comes after the view was left does not bring the task back", async () => {
    vi.useFakeTimers();
    try {
      let answer!: (task: bridge.CloudTaskSnapshot) => void;
      const read = vi.spyOn(bridge.cloud, "task").mockReturnValue(new Promise((resolve) => { answer = resolve; }));
      const onUpdate = vi.fn();
      await act(async () => root.render(<CloudTaskView task={RUNNING} onUpdate={onUpdate} onNewChat={vi.fn()} notice={vi.fn()} />));
      await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
      expect(read).toHaveBeenCalledTimes(1);
      await act(async () => root.render(<p>New chat</p>));
      await act(async () => answer({ ...RUNNING, status: "completed" }));
      expect(onUpdate).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it.each(["completed", "failed"] as const)("does not read a %s task again (bug #4189)", async (status) => {
    vi.useFakeTimers();
    try {
      const read = vi.spyOn(bridge.cloud, "task").mockResolvedValue({ ...RUNNING, status });
      await act(async () => root.render(<CloudTaskView task={{ ...RUNNING, status }} onUpdate={vi.fn()} onNewChat={vi.fn()} notice={vi.fn()} />));
      await act(async () => { await vi.advanceTimersByTimeAsync(10_000); });
      expect(read).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("reads a running task once per interval, and not at once when its status changes (bug #4189)", async () => {
    vi.useFakeTimers();
    try {
      const answers: bridge.CloudTaskStatus[] = ["pending", "in_progress", "in_progress", "completed"];
      const read = vi.spyOn(bridge.cloud, "task").mockImplementation(async () => ({ ...RUNNING, status: answers.shift() ?? "completed" }));
      const onUpdate = (task: bridge.CloudTaskSnapshot) => root.render(view(task));
      const view = (task: bridge.CloudTaskSnapshot) => <CloudTaskView task={task} onUpdate={onUpdate} onNewChat={noop} notice={noop} />;
      const noop = () => undefined;
      await act(async () => root.render(view({ ...RUNNING, status: "pending" })));
      const reads = [read.mock.calls.length];
      for (let interval = 0; interval < 6; interval++) {
        await act(async () => { await vi.advanceTimersByTimeAsync(2_000); });
        reads.push(read.mock.calls.length);
      }
      // The fourth answer says that it is completed: no read follows it.
      expect(reads).toEqual([0, 1, 2, 3, 4, 4, 4]);
      expect(host.querySelector('[aria-label="Cloud task status"]')?.textContent).toBe("Completed");
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("the WorktreeHeader's Open menu (DESKTOP_PARITY §2.6)", () => {
  const link: WorktreeLink = {
    checkout: "/home/u/.ragon/worktrees/ab12/app", cwd: "/home/u/.ragon/worktrees/ab12/app", source: "/home/u/src/app", sourceCwd: "/home/u/src/app",
    location: "worktree", snapshot: null,
  };
  const noop = () => undefined;
  const find = (selector: string, text = "") => [...host.querySelectorAll<HTMLElement>(selector)].find((entry) => (entry.textContent ?? "").includes(text))!;
  const click = (selector: string, text = "") => act(() => find(selector, text).click());
  const button = () => find('button[aria-label="Open"]');
  const menu = () => host.querySelector('[role="menu"][aria-label="Open"]');
  const items = () => [...menu()!.querySelectorAll('[role="menuitem"]')].map((item) => item.textContent);
  const openMenu = () => click('button[aria-label="Open"]');
  /** What the header asked to open: the page sends the terminal, the file manager or the editor to the main process. */
  let onOpen: ReturnType<typeof vi.fn<(where: "folder" | "terminal" | "editor") => void>>;
  beforeEach(() => {
    // The Open control is the desktop app's; `ragon web` has neither it nor Hand off.
    window.ragonWindowType = "electron";
    onOpen = vi.fn();
    act(() => root.render(
      <WorktreeHeader link={link} branch="feature/pin" canHandOff inGit environment={null} onCreateBranch={noop} branchPrefix="ragon/" onHandOff={noop} onOpen={onOpen} onAction={noop} />,
    ));
  });
  afterEach(() => { delete window.ragonWindowType; });

  it("opens the chat's folder menu from its button, and closes it the same way (tracker #3565)", () => {
    expect(menu()).toBeNull();
    expect(button().getAttribute("title")).toBe("Open the chat's folder");
    expect(button().querySelector("svg")!.getAttribute("class")).toBe("icon-svg icon-folder");
    openMenu();
    expect(menu()).not.toBeNull();
    expect(items()).toEqual(["In the editor", "In a terminal", "In the file manager"]);
    expect(onOpen).not.toHaveBeenCalled();
    openMenu();
    expect(menu()).toBeNull();
  });

  it("opens a terminal in the chat's folder from the menu, which then closes (tracker #3568)", () => {
    openMenu();
    click('[role="menuitem"]', "In a terminal");
    expect(onOpen.mock.calls).toEqual([["terminal"]]);
    expect(menu()).toBeNull();
  });

  it("opens the chat's folder in the file manager from the menu, which then closes (tracker #3571)", () => {
    openMenu();
    click('[role="menuitem"]', "In the file manager");
    expect(onOpen.mock.calls).toEqual([["folder"]]);
    expect(menu()).toBeNull();
  });
});
