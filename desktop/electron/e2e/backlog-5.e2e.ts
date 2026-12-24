// The parity backlog's B5 end to end (specs/DREAMFERENCE_RAGON_DESKTOP.md §16): Night Shift's status, and a task queued on the primary or with a number of attempts.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- backlog-5
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { taskForm } from "./scheduled-form";
import { closeLeftovers, mode } from "./apps";
import { appServers, main, open } from "./backlog-session";
import { runs } from "./stand-in";

const REPO = path.resolve(__dirname, "..", "..", "..");
const PYTHON = process.env.RAGON_REAL_PYTHON?.trim() || "python3";

function writeRealAdmin(dir: string): string {
  const admin = path.join(dir, "ragon-admin");
  fs.writeFileSync(
    admin,
    `#!/usr/bin/env bash\nset -euo pipefail\nexec ${JSON.stringify(PYTHON)} -I -c 'import sys; sys.path.insert(0, sys.argv[1]); sys.argv = ["ragon-admin", *sys.argv[2:]]; from dreamference.cli import main; main()' ${JSON.stringify(REPO)} "$@"\n`,
    { mode: 0o755 },
  );
  return admin;
}

function setRealNightTimer(home: string, window: string | null): void {
  const codexHome = path.join(home, ".ragon");
  fs.mkdirSync(codexHome, { recursive: true });
  execFileSync(
    PYTHON,
    [
      "-I",
      "-c",
      [
        "import subprocess, sys",
        "sys.path.insert(0, sys.argv[1])",
        "from dreamference.night_shift import NightShiftScheduler",
        'NightShiftScheduler.systemctl = staticmethod(lambda args: subprocess.CompletedProcess(args, 0, "", ""))',
        "NightShiftScheduler.lingering = classmethod(lambda cls: True)",
        "ok = NightShiftScheduler.enable(sys.argv[2]) if sys.argv[2] else NightShiftScheduler.disable()",
        "assert ok, 'NightShiftScheduler toggle failed'",
      ].join("\n"),
      REPO,
      window ?? "",
    ],
    {
      cwd: home,
      env: { ...process.env, HOME: home, USERPROFILE: home, XDG_CONFIG_HOME: path.join(home, ".config"), CODEX_HOME: codexHome },
      stdio: ["ignore", "pipe", "pipe"],
      timeout: 30_000,
    },
  );
}

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("B5: Scheduled shows Night Shift timer changes from real ragon-admin", async () => {
  const binDir = process.platform === "linux" ? fs.mkdtempSync(path.join(os.tmpdir(), "ragon-b5-admin-")) : null;
  const realAdmin = binDir ? writeRealAdmin(binDir) : null;
  const { page, home, close } = await open({
    env: realAdmin ? { RAGON_ADMIN: realAdmin } : undefined,
    prepare: (home) => {
      if (process.platform === "linux") setRealNightTimer(home, "01:00-07:00");
    },
  });
  try {
    await mode(page, "Work");
    await page.getByRole("button", { name: /Scheduled/ }).click();
    const view = page.getByRole("region", { name: "Scheduled" });
    // On Linux Scheduled reads `ragon-admin night status --json`; other systems say there is no timer (night.ts).
    // A timer that is on is told by Run now's tooltip, without a line of its own.
    if (process.platform === "linux") {
      await expect(page.getByRole("navigation", { name: "Scheduled sidebar" }).getByRole("button", { name: "Run now", exact: true })).toHaveAttribute("title", /Night Shift is on: it works through the queue every night, 01:00-07:00\.$/);
      await expect(view.getByRole("status")).toHaveCount(0);
    } else {
      await expect(view.getByRole("status")).toHaveText("Night Shift has no timer on this computer: queued tasks run on Run now, or on the node that takes them.");
    }
    if (process.platform === "linux") {
      setRealNightTimer(home, null);
      // Scheduled is a page: another page and back reads the timer again.
      await page.getByRole("navigation", { name: "Spaces" }).getByRole("button", { name: "Customize" }).click();
      await page.getByRole("button", { name: /Scheduled/ }).click();
      await expect(view.getByRole("status")).toHaveClass(/\boff\b/);
      await expect(view.getByRole("status")).toHaveText(
        "Night Shift is off: queued tasks wait until Run now, or until it is turned on with ragon-admin night enable.",
      );
    }
    expect(appServers(home)).toBe(1);
  } finally {
    await close();
    if (binDir) fs.rmSync(binDir, { recursive: true, force: true });
  }
});

test("B5: Scheduled queues a task on the primary or with a number of attempts", async () => {
  const { page, home, close } = await open();
  try {
    await mode(page, "Work");
    // Open from outside a thread so the task has no thread context.
    await page.getByRole("button", { name: /Scheduled/ }).click();
    const view = page.getByRole("region", { name: "Scheduled" });
    await (await taskForm(page)).getByRole("textbox", { name: "Task" }).fill("Make the retry test table-driven");
    await (await taskForm(page)).getByRole("combobox", { name: "Attempts" }).selectOption("3");
    await (await taskForm(page)).getByRole("button", { name: "Create" }).click();
    await expect(view.locator(".notice")).toContainText("Queued");
    // On the primary: the attempts are not offered, since it works a task once.
    await (await taskForm(page)).getByRole("textbox", { name: "Task" }).fill("Bump the lock file");
    await (await taskForm(page)).getByRole("textbox", { name: "Primary" }).fill("second-node");
    await expect((await taskForm(page)).getByRole("combobox", { name: "Attempts" })).toBeDisabled();
    await (await taskForm(page)).getByRole("button", { name: "Create" }).click();
    await expect.poll(() => runs(home).filter((args) => args[0] === "night" && args[1] === "add").map((args) => args.join(" "))).toEqual([
      "night add --best-of 3 Make the retry test table-driven", "night add --on second-node Bump the lock file",
    ]);
    // An address is refused before anything runs.
    await (await taskForm(page)).getByRole("textbox", { name: "Task" }).fill("Anything");
    await (await taskForm(page)).getByRole("textbox", { name: "Primary" }).fill("10.0.0.7");
    await (await taskForm(page)).getByRole("button", { name: "Create" }).click();
    await expect(page.getByText(/not an address/)).toBeVisible();
    expect(runs(home).filter((args) => args[0] === "night" && args[1] === "add")).toHaveLength(2);
    expect(appServers(home)).toBe(1);
  } finally {
    await close();
  }
});
