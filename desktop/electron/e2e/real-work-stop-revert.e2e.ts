// Work window Stop and Revert against the PACKAGED app and REAL bundled `ragon` (TG114-2, #293 / #114).
// Drives `out/Ragon-*/` over CDP (`launchOverCdp`) with its real `resources/ragon app-server`
// talking to a local scripted `/v1/responses` model server (`DREAMFERENCE_VLLM_HOST`):
//   1. Stop interrupts a running `sleep` command and leaves its OS process gone.
//   2. Revert reverses an `apply_patch` file edit on disk and removes the turn, and fails when
//      Revert does nothing.
import { expect, test } from "@playwright/test";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";

import { assertDiskRestored, packagedRealApp } from "../src/real-ragon";
import { closeDriven, launchOverCdp, type DrivenApp } from "./debug-port";

const exe = packagedRealApp(path.join(__dirname, ".."));

/** Whether this build's Stop also ends the commands a turn left running (policy.json's release switch, off or absent by default). */
const stopEndsCommands = (JSON.parse(fs.readFileSync(path.join(__dirname, "../../../ragon-rs/web/policy.json"), "utf8")) as {
  releaseSwitches?: { stopCleansBackgroundTerminals?: boolean };
}).releaseSwitches?.stopCleansBackgroundTerminals === true;
test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

interface ScriptedStub {
  url: string;
  requests: Record<string, unknown>[];
  close(): Promise<void>;
}

type OutputItem = Record<string, unknown>;

const sse = (events: Record<string, unknown>[]): string =>
  events.map((event) => `event: ${String(event.type)}\ndata: ${JSON.stringify(event)}\n\n`).join("");

function hasToolCallOutput(request: Record<string, unknown>): boolean {
  const input = request.input;
  return (
    Array.isArray(input) &&
    input.some(
      (entry) =>
        typeof entry === "object" &&
        entry !== null &&
        typeof (entry as { type?: unknown }).type === "string" &&
        ((entry as { type: string }).type.endsWith("call_output")),
    )
  );
}

function shellToolCall(request: Record<string, unknown>, command: string): OutputItem {
  const tools = Array.isArray(request.tools) ? (request.tools as { name?: unknown }[]) : [];
  const names = new Set(tools.map((tool) => (typeof tool?.name === "string" ? tool.name : "")));
  if (names.has("exec_command")) {
    return {
      type: "function_call",
      id: "fc-1",
      call_id: "call-1",
      name: "exec_command",
      arguments: JSON.stringify({ cmd: command, yield_time_ms: 30_000 }),
    };
  }
  if (names.has("shell_command")) {
    return { type: "function_call", id: "fc-1", call_id: "call-1", name: "shell_command", arguments: JSON.stringify({ command }) };
  }
  return {
    type: "function_call",
    id: "fc-1",
    call_id: "call-1",
    name: "shell",
    arguments: JSON.stringify({ command: ["powershell.exe", "-NoProfile", "-Command", command] }),
  };
}

async function startScriptedStub(respond: (request: Record<string, unknown>, turnIndex: number) => OutputItem): Promise<ScriptedStub> {
  const requests: Record<string, unknown>[] = [];
  const server = http.createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (chunk) => chunks.push(chunk));
    req.on("end", () => {
      const route = (req.url ?? "").split("?")[0].replace(/\/$/, "");
      if (req.method === "GET" && route === "/v1/models") {
        res.writeHead(200, { "Content-Type": "application/json" });
        // `owned_by: "ragon-engine"` makes the real launcher enable `apply_patch` (freeform custom tool)
        // alongside `exec_command`, matching production nodes (ragon-rs/src/lib.rs `RAGON_ENGINE_OWNER`).
        res.end(JSON.stringify({ object: "list", data: [{ id: "stub-model", object: "model", owned_by: "ragon-engine", max_model_len: 32768 }] }));
      } else if (req.method === "POST" && route === "/v1/responses") {
        let parsed: Record<string, unknown> = {};
        try {
          parsed = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
        } catch {
          parsed = {};
        }
        requests.push(parsed);
        const id = `resp-${requests.length}`;
        const item = respond(parsed, requests.length - 1);
        const usage = { input_tokens: 1, input_tokens_details: null, output_tokens: 1, output_tokens_details: null, total_tokens: 2 };
        res.writeHead(200, { "Content-Type": "text/event-stream" });
        res.end(
          sse([
            { type: "response.created", response: { id } },
            { type: "response.output_item.done", item },
            { type: "response.completed", response: { id, usage } },
          ]),
        );
      } else {
        res.writeHead(404, { "Content-Type": "application/json" });
        res.end("{}");
      }
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = (server.address() as AddressInfo).port;
  return {
    url: `http://127.0.0.1:${port}`,
    requests,
    close: () => new Promise((resolve) => server.close(() => resolve())),
  };
}

/** Whether `pid` still exists as a live (non-zombie) OS process. */
function isRunningProcess(pid: number): boolean {
  if (!Number.isInteger(pid) || pid <= 1) return false;
  try {
    process.kill(pid, 0);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ESRCH") return false;
  }
  if (process.platform === "linux") {
    try {
      const stat = fs.readFileSync(`/proc/${pid}/stat`, "utf8");
      const afterComm = stat.slice(stat.lastIndexOf(")") + 1).trim();
      if (afterComm.startsWith("Z")) return false;
    } catch {
      return false;
    }
  }
  return true;
}

/** Creates a synthetic scratch git repository with one committed file. */
function createSyntheticRepo(): { root: string; notesPath: string; initialContent: string } {
  const base = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-tg114-repo-")));
  const initialContent = "alpha line\nbeta line\n";
  const notesPath = path.join(base, "notes.txt");
  const gitEnv = { ...process.env, HOME: base, GIT_CONFIG_NOSYSTEM: "1" };
  execFileSync("git", ["init", "-q"], { cwd: base, env: gitEnv });
  execFileSync("git", ["config", "user.name", "Synthetic Tester"], { cwd: base, env: gitEnv });
  execFileSync("git", ["config", "user.email", "tester@example.invalid"], { cwd: base, env: gitEnv });
  fs.writeFileSync(notesPath, initialContent, "utf8");
  execFileSync("git", ["add", "notes.txt"], { cwd: base, env: gitEnv });
  execFileSync("git", ["commit", "-q", "-m", "seed notes"], { cwd: base, env: gitEnv });
  return { root: base, notesPath, initialContent };
}

async function launchWorkOnRepo(appExe: string, stubUrl: string, repoRoot: string): Promise<DrivenApp> {
  const welcomed = (home: string) => {
    const prefs = path.join(home, ".local", "share", "dev.dreamference.ragon");
    fs.mkdirSync(prefs, { recursive: true });
    fs.mkdirSync(path.join(home, ".ragon"), { recursive: true });
    fs.writeFileSync(path.join(prefs, "prefs.json"), JSON.stringify({ welcomed: true }));
  };
  const savedArgs = process.env.RAGON_E2E_APP_ARGS;
  process.env.RAGON_E2E_APP_ARGS = [savedArgs ?? "", "--work", "--cwd", repoRoot].filter(Boolean).join(" ");
  try {
    return await launchOverCdp(appExe, { DREAMFERENCE_VLLM_HOST: stubUrl, RAGON_HIDDEN: "1" }, 90_000, welcomed);
  } finally {
    if (savedArgs === undefined) delete process.env.RAGON_E2E_APP_ARGS;
    else process.env.RAGON_E2E_APP_ARGS = savedArgs;
  }
}

test.describe("Work window Stop and Revert on the packaged app and real ragon", () => {
  let stub: ScriptedStub | null = null;
  let app: DrivenApp | null = null;
  let repoRoot: string | null = null;
  let spawnedSleepPid = 0;

  test.afterEach(async () => {
    await closeDriven(app);
    app = null;
    if (spawnedSleepPid > 1 && isRunningProcess(spawnedSleepPid)) {
      try {
        process.kill(spawnedSleepPid, "SIGKILL");
      } catch {
        // Already exited.
      }
    }
    spawnedSleepPid = 0;
    if (stub) {
      await stub.close();
      stub = null;
    }
    if (repoRoot) {
      fs.rmSync(repoRoot, { recursive: true, force: true });
      repoRoot = null;
    }
  });

  test("Stop ends the turn, and with its release switch on the running sleep command too, on the real app-server", async () => {
    test.setTimeout(240_000);
    expect(exe, "no packaged app: run `npm run package` first").not.toBeNull();
    const repo = createSyntheticRepo();
    repoRoot = repo.root;
    const pidFile = path.join(repo.root, "sleep.pid");
    const sleepCmd = process.platform === "win32"
      ? "$p = Start-Process -FilePath powershell -ArgumentList '-NoProfile','-Command','Start-Sleep -Seconds 120' -PassThru -NoNewWindow; Set-Content -Path sleep.pid -Value $p.Id; Wait-Process -Id $p.Id"
      : "sh -c 'echo $$ > sleep.pid && exec sleep 120'";

    const userPrompt = "Run the synthetic sleep command.";
    let issuedSleep = false;
    stub = await startScriptedStub((request) => {
      const text = JSON.stringify(request.input ?? "");
      if (!issuedSleep && text.includes(userPrompt) && !hasToolCallOutput(request)) {
        issuedSleep = true;
        return shellToolCall(request, sleepCmd);
      }
      return {
        type: "message",
        role: "assistant",
        id: "msg-after-sleep",
        content: [{ type: "output_text", text: text.includes(userPrompt) ? "sleep completed normally" : "ok" }],
      };
    });

    app = await launchWorkOnRepo(exe!, stub.url, repo.root);
    const { page } = app;
    const composer = page.getByRole("textbox", { name: "Message" });
    await expect(composer).toBeVisible({ timeout: 90_000 });

    // Full Access runs the command directly without pausing on approval or remapping PIDs inside bwrap.
    const permChip = page.getByRole("button", { name: /^Change permissions:/ });
    await expect(permChip).toBeVisible({ timeout: 30_000 });
    await permChip.click();
    await page.getByRole("menuitemradio", { name: /^Full Access/i }).click();

    await composer.fill(userPrompt);
    await page.getByRole("button", { name: "Send" }).click();

    let sleepPid = 0;
    await expect
      .poll(
        () => {
          if (!fs.existsSync(pidFile)) return 0;
          const parsed = Number.parseInt(fs.readFileSync(pidFile, "utf8").trim(), 10);
          return Number.isInteger(parsed) && isRunningProcess(parsed) ? parsed : 0;
        },
        { timeout: 60_000 },
      )
      .toBeGreaterThan(1);
    sleepPid = Number.parseInt(fs.readFileSync(pidFile, "utf8").trim(), 10);
    spawnedSleepPid = sleepPid;
    expect(isRunningProcess(sleepPid)).toBe(true);

    const stopButton = page.getByRole("button", { name: "Stop", exact: true });
    await expect(stopButton).toBeVisible({ timeout: 15_000 });
    await stopButton.click();

    await expect(page.locator(".turn-note", { hasText: "Stopped." })).toBeVisible({ timeout: 15_000 });
    await expect(stopButton).toHaveCount(0);
    if (stopEndsCommands) {
      await expect.poll(() => isRunningProcess(sleepPid), { timeout: 15_000 }).toBe(false);
    } else {
      // The known gap while the switch is off: Stop ends the turn and the command lives on. When this
      // fails, Stop ends commands without the switch: drop this branch.
      await page.waitForTimeout(3_000);
      expect(isRunningProcess(sleepPid), "Stop ends commands only with the release switch on").toBe(true);
    }
    await expect(page.getByText("sleep completed normally")).toHaveCount(0);
  });

  test("Revert restores the edited file content on disk, and fails when Revert does nothing", async () => {
    test.setTimeout(240_000);
    expect(exe, "no packaged app: run `npm run package` first").not.toBeNull();
    const repo = createSyntheticRepo();
    repoRoot = repo.root;
    const editedContent = "alpha line\nedited by scripted model\n";
    const patchText = [
      "*** Begin Patch",
      "*** Update File: notes.txt",
      "@@",
      " alpha line",
      "-beta line",
      "+edited by scripted model",
      "*** End Patch",
      "",
    ].join("\n");

    const userPrompt = "Edit notes.txt with a synthetic line.";
    let issuedPatch = false;
    stub = await startScriptedStub((request) => {
      const text = JSON.stringify(request.input ?? "");
      if (!issuedPatch && text.includes(userPrompt) && !hasToolCallOutput(request)) {
        issuedPatch = true;
        return {
          type: "custom_tool_call",
          call_id: "call-patch-1",
          name: "apply_patch",
          input: patchText,
        };
      }
      return {
        type: "message",
        role: "assistant",
        id: "msg-patched",
        content: [{ type: "output_text", text: text.includes(userPrompt) ? "Synthetic edit applied to notes.txt." : "ok" }],
      };
    });

    app = await launchWorkOnRepo(exe!, stub.url, repo.root);
    const { page } = app;
    const composer = page.getByRole("textbox", { name: "Message" });
    await expect(composer).toBeVisible({ timeout: 90_000 });

    await composer.fill(userPrompt);
    await page.getByRole("button", { name: "Send" }).click();

    await expect(page.getByText("Synthetic edit applied to notes.txt.")).toBeVisible({ timeout: 90_000 });
    expect(fs.readFileSync(repo.notesPath, "utf8")).toBe(editedContent);

    const revertButton = page.locator(".turn").last().getByRole("button", { name: "Revert" });
    await expect(revertButton).toBeVisible({ timeout: 15_000 });

    // When Revert does nothing (cancelled/no-op), the disk-restore check must fail.
    page.once("dialog", (dialog) => void dialog.dismiss());
    await revertButton.click();
    await page.waitForTimeout(400);
    expect(() => assertDiskRestored(repo.notesPath, repo.initialContent)).toThrow(/Revert did not restore/);

    // Accepting Revert undoes the turn's patch on disk and removes the turn from the thread.
    let confirmPrompt = "";
    page.once("dialog", (dialog) => {
      confirmPrompt = dialog.message();
      void dialog.accept();
    });
    await revertButton.click();

    await expect.poll(() => confirmPrompt, { timeout: 10_000 }).toContain("undo the file changes it made");
    await expect.poll(() => fs.readFileSync(repo.notesPath, "utf8"), { timeout: 15_000 }).toBe(repo.initialContent);
    assertDiskRestored(repo.notesPath, repo.initialContent);
    await expect(page.getByText("Synthetic edit applied to notes.txt.")).toHaveCount(0, { timeout: 15_000 });
  });
});
