// Run after packaging with RAGON_E2E_NIGHT_LAUNCHER and RAGON_E2E_NIGHT_ADMIN set to
// absolute paths to a built ragon and a checkout's venv/bin/ragon-admin, respectively.
// npm run e2e -- night-shift-real
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { main, open, prefsFile, readPrefs, startWork } from "./backlog-session";
import { projectFolders, received } from "./stand-in";

const launcher = process.env.RAGON_E2E_NIGHT_LAUNCHER;
const admin = process.env.RAGON_E2E_NIGHT_ADMIN;
const title = "Revise the example overnight";
const original = "Original example.\n";

test.skip(process.platform === "win32", "needs ragon-admin and its POSIX venv");
test.skip(!launcher && !admin, "needs a built ragon launcher and ragon-admin from the checkout");
test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("a chat queues a real Night Shift task and shows and applies its result", async () => {
  if (!launcher || !admin || !path.isAbsolute(launcher) || !path.isAbsolute(admin)) {
    throw new Error("Set both RAGON_E2E_NIGHT_LAUNCHER and RAGON_E2E_NIGHT_ADMIN to absolute paths");
  }

  const gitEnv = { GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null", GIT_TEMPLATE_DIR: "" };
  const { app, page, home, close } = await open({
    nightLauncher: launcher,
    env: gitEnv,
    prepare: (home) => {
      const repo = projectFolders(home).fetcher;
      const git = (...args: string[]) => execFileSync("git", args, {
        cwd: repo,
        env: { PATH: process.env.PATH, HOME: home, ...gitEnv },
      });
      fs.writeFileSync(path.join(repo, "example.txt"), original);
      git("init", "--quiet");
      git("config", "user.name", "Night Shift Fixture");
      git("config", "user.email", "fixture@example.test");
      git("add", "example.txt");
      git("commit", "--quiet", "-m", "Add example");

      // The launcher detects a local runner via this install path.
      const bin = path.join(home, ".local", "bin");
      fs.mkdirSync(bin, { recursive: true });
      fs.symlinkSync(admin, path.join(bin, "ragon-admin"));
      const config = path.join(home, ".config", "dreamference");
      fs.mkdirSync(config, { recursive: true });
      fs.writeFileSync(path.join(config, "config.toml"), "[night]\nbest_of = 1\nindex = false\nrefine = false\n");
    },
  });
  try {
    const repo = projectFolders(home).fetcher;
    const example = path.join(repo, "example.txt");
    const codexHome = path.join(home, ".ragon");
    const tasks = path.join(codexHome, "night", "tasks");
    const thread = "Review the example";
    await startWork(app, page, home, thread);
    await expect(page.locator(".item.agent")).toHaveCount(1, { timeout: 15_000 });
    const turn = received(home).find((line) => line.method === "turn/start");
    expect(turn?.params?.threadId).toBeTruthy();

    const composer = page.locator(".composer textarea");
    await composer.fill(`/night add ${title}`);
    await composer.press("Enter");
    const taskFiles = () => fs.existsSync(tasks) ? fs.readdirSync(tasks).filter((name) => name.endsWith(".json")) : [];
    await expect.poll(() => taskFiles().length).toBe(1);
    const id = path.basename(taskFiles()[0], ".json");
    await expect.poll(() => fs.existsSync(prefsFile(home)) ? readPrefs(home).nightThreads : undefined)
      .toEqual({ [id]: turn?.params?.threadId });
    const card = page.getByRole("region", { name: `Night Shift: ${title}` });
    await expect(card.locator(".night-status")).toHaveText("queued");
    await expect(card.getByRole("button", { name: "Apply", exact: true })).toHaveCount(0);

    const output = execFileSync(path.join(path.dirname(admin), "python"), [
      path.join(__dirname, "night-shift-run-fixture.py"), admin, "night", "run",
      "--minutes", "1", "--idle-minutes", "0", "--ignore-open-sessions",
    ], {
      cwd: repo,
      env: {
        PATH: process.env.PATH, HOME: home, CODEX_HOME: codexHome, XDG_CONFIG_HOME: path.join(home, ".config"),
        RAGON_NIGHT_RAGON_BIN: launcher, DREAMFERENCE_VLLM_HOST: "http://127.0.0.1:1", ...gitEnv,
      },
      encoding: "utf8", timeout: 75_000,
    });
    expect(output).toContain("Night Shift finished: 1 done");

    await page.locator(".thread", { hasText: "flaky retry" }).first().click();
    await expect(card).toHaveCount(0);
    await page.locator(".thread", { hasText: thread }).first().click();
    await expect(card.locator(".night-status")).toHaveText("done");
    await expect(card.getByRole("note", { name: /From the night's report/ })).toContainText(`night/${id}`);
    expect(fs.readFileSync(example, "utf8")).toBe(original);

    await card.getByRole("button", { name: "Apply", exact: true }).click();
    await expect(card).toContainText(`Applied night/${id}`);
    expect(fs.readFileSync(example, "utf8")).toBe("Revised by Night Shift.\n");

    await card.getByRole("button", { name: "Open the result" }).click();
    const scheduled = page.getByRole("region", { name: "Scheduled" });
    await expect(scheduled.locator(".night-details")).toContainText("Revised the example in its Night Shift worktree.");
  } finally {
    await close();
  }
});
