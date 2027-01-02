// The PACKAGED app against the REAL `ragon` (audit row 47). The other specs in this folder run the
// unpackaged main process against stand-in.ts, which answers any unknown JSON-RPC method with an empty
// list and ignores unknown flags, so a renamed app-server method, a flag `ragon` no longer takes, a
// fuse that is off or a Chromium that cannot start its sandbox would leave them green. These tests start
// what `npm run package` leaves in out/Ragon-linux-<arch>/ (fuses flipped, asar integrity on, the
// `ragon` of the release build inside resources/) and drive it over the debug port (debug-port.ts):
// the real `ragon app-server` talks to a model server of ours (real-stub.ts) through
// DREAMFERENCE_VLLM_HOST, and nothing is scripted but that model's answer.
//
// Skipped unless RAGON_REAL_E2E=1 (the release build's desktop job sets it after `npm run make`, with the
// Chromium sandbox profile installed and a display). RAGON_GATE_APP names another packaged executable.
//   RAGON_E2E_APP_ARGS   extra flags for a box that cannot run the sandbox (`--no-sandbox`); CI sets none,
//                        so the sandbox is the one the user's install has.
// Sign-in and Admin mode stay with the gate's specs (gate-signin.e2e.ts, node-pieces.e2e.ts), which run
// the same packaged app against a real node; this build has no accounts service to sign in to.
import { expect, test, type Page } from "@playwright/test";
import { FuseState, FuseV1Options, getCurrentFuseWire } from "@electron/fuses";
import { execFile, execFileSync, spawn, spawnSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import { appVersionLine, bundledRagon, closeDriven, launchInHome, launchOverCdp, stopApp, welcomed, type DrivenApp } from "./debug-port";
import { binName, homeEnv, readConfigFromRealAppServer, writeBin } from "./node-bin";
import { startStub, userTexts, type Stub } from "./real-stub";
import { readSettingsLines } from "./settings-language";
import { needsOwnClipboard } from "./private-clipboard";
import { startPrimary } from "./replaced-primary";

const out = path.join(__dirname, "..", "out");
/** The packaged executable: RAGON_GATE_APP, else the Linux build `npm run package` left. */
function packaged(): string | null {
  if (process.env.RAGON_GATE_APP) return process.env.RAGON_GATE_APP;
  try {
    for (const dir of fs.readdirSync(out).filter((name) => name.startsWith("Ragon-linux-"))) {
      const exe = path.join(out, dir, "Ragon");
      if (fs.existsSync(exe)) return exe;
    }
  } catch {
    // No out/ folder.
  }
  return null;
}

const exe = packaged();
test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

test("the packaged binary has the fuses forge.config.js flips, so the stand-in specs' unpackaged Electron is not what ships", async () => {
  expect(exe, "no packaged app: run `npm run package` first").not.toBeNull();
  const wire = await getCurrentFuseWire(exe!);
  const state = (name: keyof typeof FuseV1Options) => FuseState[wire[FuseV1Options[name]] as number];
  expect({
    RunAsNode: state("RunAsNode"),
    EnableCookieEncryption: state("EnableCookieEncryption"),
    EnableNodeOptionsEnvironmentVariable: state("EnableNodeOptionsEnvironmentVariable"),
    EnableNodeCliInspectArguments: state("EnableNodeCliInspectArguments"),
    EnableEmbeddedAsarIntegrityValidation: state("EnableEmbeddedAsarIntegrityValidation"),
    OnlyLoadAppFromAsar: state("OnlyLoadAppFromAsar"),
    GrantFileProtocolExtraPrivileges: state("GrantFileProtocolExtraPrivileges"),
    WasmTrapHandlers: state("WasmTrapHandlers"),
  }).toEqual({
    RunAsNode: "DISABLE",
    EnableCookieEncryption: "ENABLE",
    EnableNodeOptionsEnvironmentVariable: "DISABLE",
    EnableNodeCliInspectArguments: "DISABLE",
    EnableEmbeddedAsarIntegrityValidation: "ENABLE",
    OnlyLoadAppFromAsar: "ENABLE",
    GrantFileProtocolExtraPrivileges: "DISABLE",
    WasmTrapHandlers: "ENABLE",
  });
  // RunAsNode off, seen from outside: the binary does not behave as `node` when asked to.
  const asNode = spawnSync(exe!, ["-e", "console.log('ran as node')"], { env: { ...process.env, ELECTRON_RUN_AS_NODE: "1" }, encoding: "utf8", timeout: 30_000 });
  expect(`${asNode.stdout}`).not.toContain("ran as node");
});

test("the `ragon` inside the package is the release build's and answers its own app-server flags", () => {
  const bundled = path.join(path.dirname(exe!), "resources", "ragon");
  expect(fs.existsSync(bundled), `${bundled} (the build bundles ragon beside the asar)`).toBe(true);
  const version = execFileSync(bundled, ["--version"], { encoding: "utf8", timeout: 30_000 }).trim();
  expect(version).toMatch(/^ragon \d+\.\d+\.\d+/);
  const resource = fs.readFileSync(path.join(path.dirname(exe!), "resources", "ragon.version"), "utf8").trim();
  expect(version).toContain(resource);
  // The flags main process passes (src/server.ts) are ones the real binary knows: a stand-in takes any.
  const help = spawnSync(bundled, ["-c", "features.code_mode_host=true", "app-server", "--help"], { encoding: "utf8", timeout: 30_000 });
  expect(help.status, help.stderr).toBe(0);
});

// Only runs/7125.sh runs this case. It has a name of its own because the release build counts the lines that
// begin with `test(` and wants that many passes.
if (process.env.RAGON_E2E_ADVISOR === "1") {
  const ownRun = test;
  ownRun("#7125 the packaged Advisor panel shows the launcher's status, answer and refusal", async () => {
    test.setTimeout(240_000);
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-advisor-e2e-"));
    const codexHome = path.join(home, ".ragon");
    const state = path.join(home, "advisor");
    const id = randomUUID();
    const question = `What should this fixture do? ${randomUUID()}`;
    const marker = `Review marker ${randomUUID()}`;
    let available = true;
    let offered = true;
    const asked: string[] = [];
    let primary: Awaited<ReturnType<typeof startPrimary>> | undefined;
    let app: DrivenApp | null = null;
    try {
      primary = await startPrimary(path.join(home, "primary"), id, {
        accounts: false,
        answer(req, res) {
          const route = `${req.method} ${req.url}`;
          const reply = (status: number, body: unknown) =>
            res.writeHead(status, { "Content-Type": "application/json" }).end(JSON.stringify(body));
          if (route === "GET /ragon/v1/info") {
            reply(200, { node_id: id, node_name: "fixture-primary", primary_id: id, accounts: false, advisor: offered });
          } else if (route === "GET /ragon/v1/advisor/v1/models") {
            reply(available ? 200 : 503, available ? { data: [{ id: "fixture-advisor", state: "ready" }] } : {});
          } else if (route === "POST /ragon/v1/advisor/v1/chat/completions") {
            let input = "";
            req.setEncoding("utf8").on("data", (chunk: string) => { input += chunk; });
            req.on("end", () => {
              asked.push(input);
              reply(200, { choices: [{ message: { content: JSON.stringify({
                verdict: "revise", findings: [], next_step: marker,
              }) } }] });
            });
          } else {
            return false;
          }
          return true;
        },
      });
      const env = {
        DREAMFERENCE_VLLM_HOST: primary.url, DREAMFERENCE_CONFIG_PATH: "",
        RAGON_ADVISOR_STATE_DIR: state, RAGON_ADVISOR_LEVEL: "verdict", RAGON_BIN: "", RAGON_HIDDEN: "1",
      };
      const run = promisify(execFile);
      const cli = async (...args: string[]) => (await run(bundledRagon(exe!), args, {
        cwd: home, env: { ...process.env, ...homeEnv(home), CODEX_HOME: codexHome, ...env }, timeout: 30_000,
      })).stdout.trim();
      welcomed(home);
      fs.mkdirSync(codexHome, { recursive: true });
      const login = async (...args: string[]) => {
        const output = await cli("login", "--primary", primary!.url, "--json", ...args);
        return JSON.parse(output.split("\n").at(-1)!) as { certificate?: string; ok?: boolean; error?: string };
      };
      // The launcher confirms the disposable primary using the same pinning path as a real profile.
      const look = await login("--look");
      expect(look.error).toBeFalsy();
      expect(look.certificate).toBeTruthy();
      expect((await login("--fingerprint", look.certificate!)).ok).toBe(true);
      fs.writeFileSync(path.join(codexHome, "config.toml"), "[features]\nadvisor_stream = false\n");

      // A paired local setup takes precedence. Give the CLI the on-disk fixture read by setup.rs.
      fs.mkdirSync(state);
      const peer = "fixture-peer";
      const loopback = Object.values(os.networkInterfaces()).flat().find((addr) => addr?.internal && addr.family === "IPv4");
      if (!loopback) throw new Error("The recorded setup fixture needs IPv4 loopback");
      const url = `http://${loopback.address}:${new URL(primary.url).port}`;
      const key = Buffer.from("disposable fixture key");
      const peers = Buffer.from("ssh-ed25519 disposable fixture public key");
      const digest = createHash("sha256");
      for (const field of [Buffer.from("ragon-advisor-link-binding-v1"), Buffer.from(peer), Buffer.from(url),
        Buffer.alloc(0), Buffer.alloc(0), key, peers]) {
        const length = Buffer.alloc(8);
        length.writeBigUInt64BE(BigInt(field.length));
        digest.update(length).update(field);
      }
      fs.writeFileSync(path.join(state, "link.key"), key);
      fs.writeFileSync(path.join(state, "link.peers"), peers);
      fs.writeFileSync(path.join(state, "link.bind"), digest.digest("hex"));
      const recorded = path.join(state, "state.json");
      fs.writeFileSync(recorded, JSON.stringify({ installed: true, peer, url, ca_file: "" }));

      app = await launchInHome(exe!, env, home, 90_000);
      const { page } = app;
      const box = page.getByRole("textbox", { name: "Message", exact: true });
      const status = page.locator(".advisor-line");
      const panel = page.getByRole("region", { name: "Advisor", exact: true });
      await expect(box).toBeVisible({ timeout: 90_000 });
      expect(await cli("advise", "--status")).toMatch(/^advisor node: this box \(.*\)\nlevel: verdict$/m);
      await expect(status).toHaveText("Advisor: on (this box, verdict only)");

      fs.unlinkSync(recorded);
      const send = async (text: string) => {
        await box.fill(text);
        await box.press("Enter");
        await expect(panel).toBeVisible({ timeout: 30_000 });
      };
      expect(await cli("advise", "--status")).toMatch(/^advisor node: the cluster \(.*\)\nlevel: verdict$/m);
      await page.reload();
      await expect(status).toHaveText("Advisor: on (the cluster, verdict only)");
      await send(`/advisor ${question}`);
      await expect(panel.locator("pre")).toHaveText(`Next step: ${marker}`);
      expect(asked).toHaveLength(1);
      expect(asked[0]).toContain(question);
      await panel.getByRole("button", { name: "Close" }).click();

      available = false;
      const retry = `/advisor ${question} (retry)`;
      await send(retry);
      await expect(panel).toContainText("advisor not answering the probe: status 503");
      await expect(panel.locator("pre")).toHaveCount(0);
      await expect(box).toHaveValue(retry);
      expect(asked).toHaveLength(1);

      // The node stops offering an advisor: the panel shows the built launcher's unavailable status.
      offered = false;
      expect(await cli("advise", "--status")).toMatch(/^advisor node: none\nlevel: verdict \(moot: /m);
      await page.reload();
      await expect(status).toHaveText("Advisor: off (no advisor node)");
    } finally {
      try {
        await closeDriven(app);
      } finally {
        await primary?.close();
        fs.rmSync(home, { recursive: true, force: true });
      }
    }
  });
}

test.describe("the app on its bundled ragon and a model of ours", () => {
  let stub: Stub;
  let app: DrivenApp | null = null;
  test.beforeEach(async () => {
    stub = await startStub("pong");
  });
  test.afterEach(async () => {
    await closeDriven(app);
    app = null;
    await stub.close();
  });

  const start = async (editFiles = false, extraEnv: Record<string, string> = {}): Promise<DrivenApp> => {
    // The first-run page (its own spec) is marked seen; everything else the real app decides.
    const welcomed = (home: string) => {
      const prefs = path.join(home, ".local", "share", "dev.dreamference.ragon");
      fs.mkdirSync(prefs, { recursive: true });
      fs.mkdirSync(path.join(home, ".ragon"), { recursive: true });
      fs.writeFileSync(path.join(prefs, "prefs.json"), JSON.stringify({ welcomed: true }));
      const config = path.join(home, ".config", "dreamference");
      fs.mkdirSync(config, { recursive: true });
      fs.writeFileSync(path.join(config, "config.toml"), editFiles ? "[features]\ndesktop_file_edit = true\n" : "");
    };
    app = await launchOverCdp(exe!, { DREAMFERENCE_VLLM_HOST: stub.url, DREAMFERENCE_CONFIG_PATH: "", RAGON_BIN: "", RAGON_HIDDEN: "1", ...extraEnv }, 90_000, welcomed);
    return app;
  };

  const runAudit = async (
    extraEnv: Record<string, string> = {},
    prepare?: (home: string) => Record<string, string> | void,
  ): Promise<{ code: number | null; signal: NodeJS.Signals | null; stdout: string; stderr: string; homeSeededPrefs: boolean }> => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-audit-e2e-"));
    try {
      fs.mkdirSync(path.join(home, ".ragon"), { recursive: true });
      const preparedEnv = prepare?.(home) ?? {};
      const env: NodeJS.ProcessEnv = {
        ...process.env,
        ...homeEnv(home),
        CODEX_HOME: path.join(home, ".ragon"),
        XDG_CONFIG_HOME: path.join(home, ".config"),
        XDG_DATA_HOME: path.join(home, ".local", "share"),
        DREAMFERENCE_VLLM_HOST: stub.url,
        RAGON_APP_AUDIT: "8",
        ELECTRON_ENABLE_LOGGING: "1",
        LANG: "en_US.UTF-8",
        LANGUAGE: "en",
        ...preparedEnv,
        ...extraEnv,
      };
      if (!("RAGON_BIN" in extraEnv) && !("RAGON_BIN" in preparedEnv)) delete env.RAGON_BIN;
      delete env.RAGON_HIDDEN;
      delete env.RAGON_GATE_E7_DIR;
      delete env.RAGON_GATE_ADMIN_DIR;
      const prefsFile = path.join(home, ".local", "share", "dev.dreamference.ragon", "prefs.json");
      const homeSeededPrefs = fs.existsSync(prefsFile);
      const extraArgs = (process.env.RAGON_E2E_APP_ARGS ?? "").split(/\s+/).filter(Boolean);
      const child = spawn(exe!, extraArgs, { env, stdio: ["ignore", "pipe", "pipe"] });
      let stdout = "";
      let stderr = "";
      child.stdout?.on("data", (chunk: Buffer) => {
        stdout = (stdout + chunk.toString("utf8")).slice(-16_384);
      });
      child.stderr?.on("data", (chunk: Buffer) => {
        stderr = (stderr + chunk.toString("utf8")).slice(-16_384);
      });
      try {
        const [code, signal] = await once(child, "close") as [number | null, NodeJS.Signals | null];
        return { code, signal, stdout, stderr, homeSeededPrefs };
      } finally {
        await stopApp(child);
      }
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  };

  test("the eight-second audit exits cleanly after the composer mounts and bundled ragon initializes", async () => {
    test.setTimeout(75_000);
    // Launch directly against an unseeded first-run HOME (welcomed unset, so WelcomeDialog opens over .composer)
    // without attaching CDP against the 8s self-exit timer, and place a failing decoy `ragon` on PATH and ~/.local/bin.
    const clean = await runAudit({}, (home) => {
      const decoyDir = path.join(home, ".local", "bin");
      fs.mkdirSync(decoyDir, { recursive: true });
      writeBin(path.join(decoyDir, binName("ragon")), "#!/usr/bin/env node\nprocess.exit(97);\n");
      return { PATH: `${decoyDir}${path.delimiter}${process.env.PATH ?? ""}` };
    });
    expect(clean.homeSeededPrefs).toBe(false);
    expect([clean.code, clean.signal], clean.stderr).toEqual([0, null]);
    expect(clean.stdout).toContain("ragon-app: startup audit passed");
    expect(clean.stderr).not.toContain("ragon-app: audit:");

    // Negative control: when the app-server exits without completing initialize/initialized, RAGON_APP_AUDIT exits 1.
    const broken = await runAudit({ RAGON_APP_AUDIT: "2" }, (home) => {
      const bad = path.join(home, binName("broken-ragon"));
      writeBin(bad, "#!/usr/bin/env node\nprocess.exit(42);\n");
      return { RAGON_BIN: bad };
    });
    expect(broken.code, broken.stderr).toBe(1);
    expect(broken.stderr).toContain("ragon-app: audit: the bundled ragon app-server exited with status 42");
    expect(broken.stderr).toContain("ragon-app: audit: the window never completed the app-server handshake");

    // Give CDP time to attach in the early-quit control. The clean eight-second run above has no CDP.
    for (const audit of ["30", ""] as const) {
      await test.step(audit ? "early renderer quit fails the audit" : "ordinary renderer quit exits cleanly", async () => {
        app = await launchOverCdp(exe!, {
          DREAMFERENCE_VLLM_HOST: stub.url,
          RAGON_APP_AUDIT: audit,
          RAGON_HIDDEN: "1",
        }, 15_000);
        let stderr = "";
        app.child.stderr?.on("data", (chunk: Buffer) => {
          stderr = (stderr + chunk.toString("utf8")).slice(-16_384);
        });
        const exited = once(app.child, "close");
        await app.page.evaluate(() => {
          const bridge = (window as unknown as {
            electronBridge: { sendMessageFromView(message: unknown): Promise<unknown> };
          }).electronBridge;
          setTimeout(() => void bridge.sendMessageFromView({ type: "app/quit" }).catch(() => undefined), 0);
        });
        expect(await exited, stderr).toEqual([audit ? 1 : 0, null]);
        if (audit) expect(stderr).toContain("ragon-app: audit: quit before the startup verdict");
        await closeDriven(app);
        app = null;
      });
    }
  });

  async function fileTab(editFiles: boolean): Promise<{ page: DrivenApp["page"]; dir: string; file: string }> {
    const { page, home } = await start(editFiles);
    const box = page.getByPlaceholder("Ask anything…");
    await expect(box).toBeVisible({ timeout: 90_000 });
    await box.fill("Open a task for the file tab proof.");
    await page.getByRole("button", { name: "Send" }).click();
    await expect(page.getByText("pong").first()).toBeVisible({ timeout: 120_000 });
    const ask = path.join(home, ".ragon", "ask");
    const dirs = fs.readdirSync(ask, { withFileTypes: true }).filter((entry) => entry.isDirectory() && entry.name.startsWith("q-"));
    expect(dirs).toHaveLength(1);
    const dir = path.join(ask, dirs[0].name);
    const file = path.join(dir, "draft.txt");
    fs.writeFileSync(file, "initial\n");
    await page.keyboard.press("ControlOrMeta+Shift+E");
    await page.getByRole("navigation", { name: "Files" }).getByRole("button", { name: "draft.txt" }).click();
    await expect(page.getByRole("tabpanel", { name: "draft.txt" }).locator(".code-text")).toContainText("initial");
    return { page, dir, file };
  }

  const saveThroughBridge = (page: DrivenApp["page"], file: string, value: string) =>
    page.evaluate(async ({ file, value }) => {
      const { electronBridge } = window as unknown as { electronBridge: { sendMessageFromView(message: unknown): Promise<unknown> } };
      return electronBridge.sendMessageFromView({ type: "file/save-edit", path: file, expected: value, text: "replacement" });
    }, { file, value: Buffer.from(value).toString("base64") });

  test("file tab stays read-only by default", async () => {
    test.setTimeout(240_000);
    const { page, file } = await fileTab(false);
    const tab = page.getByRole("tabpanel", { name: "draft.txt" });
    await expect(tab.getByRole("button", { name: "Edit", exact: true })).toHaveCount(0);
    await expect(saveThroughBridge(page, file, "initial\n")).rejects.toThrow("Desktop file editing is off.");
    expect(fs.readFileSync(file, "utf8")).toBe("initial\n");
  });

  test("file tab saves within the task and asks before overwriting disk changes", async () => {
    test.setTimeout(240_000);
    const { page, file, dir } = await fileTab(true);
    const tab = page.getByRole("tabpanel", { name: "draft.txt" });
    const edit = tab.getByRole("button", { name: "Edit", exact: true });
    const save = tab.getByRole("button", { name: "Save", exact: true });
    const draft = tab.getByRole("textbox", { name: "File contents" });
    await expect(edit).toBeVisible();
    await edit.click();
    await draft.fill("saved in the app\n");
    await save.click();
    await expect(tab.locator(".code-text")).toContainText("saved in the app");
    expect(fs.readFileSync(file, "utf8")).toBe("saved in the app\n");

    await edit.click();
    await draft.fill("keep my draft\n");
    fs.writeFileSync(file, "external change\n");
    await save.click();
    const question = tab.getByRole("group", { name: "File changed on disk" });
    await expect(question).toBeVisible();
    expect(fs.readFileSync(file, "utf8")).toBe("external change\n");
    await question.getByRole("button", { name: "Keep editing" }).click();
    await expect(draft).toHaveValue("keep my draft\n");
    await save.click();
    await expect(question).toBeVisible();
    fs.writeFileSync(file, "another external change\n");
    await question.getByRole("button", { name: "Overwrite" }).click();
    await expect.poll(() => fs.readFileSync(file, "utf8")).toBe("another external change\n");
    await expect(question.getByRole("button", { name: "Overwrite" })).toBeEnabled();
    await question.getByRole("button", { name: "Overwrite" }).click();
    await expect(tab.locator(".code-text")).toContainText("keep my draft");
    expect(fs.readFileSync(file, "utf8")).toBe("keep my draft\n");

    const missing = path.join(dir, "missing.txt");
    const outside = path.join(dir, "..", "outside.txt");
    const gitDir = path.join(dir, ".git");
    fs.mkdirSync(gitDir);
    const gitFile = path.join(gitDir, "config");
    fs.writeFileSync(gitFile, "protected");
    fs.writeFileSync(outside, "protected");
    await expect(saveThroughBridge(page, missing, "")).rejects.toThrow();
    await expect(saveThroughBridge(page, outside, "protected")).rejects.toThrow(/inside this task/);
    await expect(saveThroughBridge(page, gitFile, "protected")).rejects.toThrow(/outside Git metadata/);
    expect(fs.existsSync(missing)).toBe(false);
    expect(fs.readFileSync(outside, "utf8")).toBe("protected");
    expect(fs.readFileSync(gitFile, "utf8")).toBe("protected");

    const outsideDir = path.join(dir, "..", "outside-folder");
    const link = path.join(dir, "linked-folder");
    fs.mkdirSync(outsideDir);
    fs.writeFileSync(path.join(outsideDir, "data.txt"), "protected");
    fs.symlinkSync(outsideDir, link, process.platform === "win32" ? "junction" : "dir");
    await expect(saveThroughBridge(page, path.join(link, "data.txt"), "protected")).rejects.toThrow(/inside this task/);
    expect(fs.readFileSync(path.join(outsideDir, "data.txt"), "utf8")).toBe("protected");

    // The open project's folder is a separate grant from the task's current folder.
    await page.getByRole("button", { name: "Mode", exact: true }).click();
    await page.getByRole("menuitemradio", { name: /^Work/ }).click();
    await page.getByRole("button", { name: "New project" }).first().click();
    const project = page.getByRole("dialog", { name: "New project" });
    await project.getByRole("textbox", { name: "Name", exact: true }).fill("File edit project");
    await project.getByRole("button", { name: "Create project" }).click();
    const header = page.locator(".server-project h2", { hasText: "File edit project" });
    await expect(header).toBeVisible();
    const root = ((await header.getAttribute("title")) ?? "").split("\n")[1] ?? "";
    expect(path.isAbsolute(root)).toBe(true);
    const projectFile = path.join(root, "project.txt");
    fs.writeFileSync(projectFile, "existing");
    await expect(saveThroughBridge(page, projectFile, "existing")).resolves.toEqual({ saved: true });
    expect(fs.readFileSync(projectFile, "utf8")).toBe("replacement");
  });

  test("an Ask turn: the page reaches the real app-server, which asks the model and the answer comes back", async () => {
    test.setTimeout(240_000);
    const { page } = await start();
    const box = page.getByPlaceholder("Ask anything…");
    await expect(box).toBeVisible({ timeout: 90_000 });
    await box.fill("Is the real app-server there?");
    await page.getByRole("button", { name: "Send" }).click();
    // The model's answer is on the page: initialize, thread/start and turn/start were all valid for the real server.
    await expect(page.getByText("pong").first()).toBeVisible({ timeout: 120_000 });
    // And the real session asked our model with the question inside the request.
    expect(stub.requests.length).toBeGreaterThan(0);
    expect(stub.requests.some((body) => JSON.stringify(body).includes("Is the real app-server there?"))).toBe(true);
  });

  test("#7125 a packaged Ask turn is stopped, asked again and its predicted message is taken", async () => {
    test.setTimeout(240_000);
    const first = "Count the retries slowly.";
    const second = "Just name the retry limit.";
    const predicted = "Add a test for the retry limit";
    // The first turn stays running until the spec lets it go, after Stop.
    let release = (): void => {};
    const held = new Promise<void>((resolve) => { release = resolve; });
    await stub.close();
    stub = await startStub(async (request) => {
      const text = userTexts(request).at(-1) ?? "";
      if (text.includes("most likely to send next")) return predicted;
      if (text.includes(second)) return "Three retries.";
      if (text.includes(first)) {
        await held;
        return "The stopped turn's answer.";
      }
      return "pong";
    });
    try {
      const { page } = await start();
      const box = page.getByPlaceholder("Ask anything…");
      await expect(box).toBeVisible({ timeout: 90_000 });
      await page.keyboard.press("ControlOrMeta+,");
      const settings = page.getByRole("region", { name: "Settings" });
      await settings.getByRole("button", { name: "Suggested prompts" }).click();
      await settings.getByRole("checkbox", { name: "Predict my next message when a turn ends" }).check();
      await page.keyboard.press("Escape");

      const composer = page.getByRole("textbox", { name: "Message", exact: true });
      const stop = page.getByRole("button", { name: "Stop", exact: true });
      await composer.fill(first);
      await page.getByRole("button", { name: "Send" }).click();
      await expect.poll(() => stub.requests.some((body) => userTexts(body).at(-1)?.includes(first)), { timeout: 120_000 }).toBe(true);
      await stop.click();
      await expect(stop).toHaveCount(0, { timeout: 30_000 });
      release();

      await composer.fill(second);
      await page.getByRole("button", { name: "Send" }).click();
      await expect(page.getByText("Three retries.").first()).toBeVisible({ timeout: 120_000 });
      await expect(page.getByText("The stopped turn's answer.")).toHaveCount(0);
      // The prediction waits in grey in the empty composer; Tab takes it into the draft and does not send it.
      await expect(composer).toHaveAttribute("placeholder", `${predicted}   (Tab to use)`, { timeout: 60_000 });
      await composer.focus();
      await page.keyboard.press("Tab");
      await expect(composer).toHaveValue(predicted);
      await expect(page.locator(".item.user", { hasText: predicted })).toHaveCount(0);
    } finally {
      release();
    }
  });

  test("the window's own app-server is up and the page shows no connection error", async () => {
    test.setTimeout(180_000);
    const { page } = await start();
    await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 90_000 });
    // Work lists projects and threads with methods only the real server answers truthfully.
    await page.getByRole("button", { name: "Mode", exact: true }).click();
    await page.getByRole("menuitemradio", { name: /^Work/ }).click();
    await expect.poll(() => page.url(), { timeout: 30_000 }).toBe("app://-/index.html#work");
    await page.waitForTimeout(3_000);
    const text = await page.locator("body").innerText();
    expect(text).not.toMatch(/unknown (variant|method)|invalid request|could not start|app-server (exited|stopped)/i);
  });

  test("Settings › Connections, the device's page, opens on the real app", async () => {
    test.setTimeout(180_000);
    const { page } = await start();
    await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 90_000 });
    await page.keyboard.press("ControlOrMeta+,");
    const settings = page.getByRole("region", { name: "Settings" });
    await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Connections", exact: true }).click();
    await expect(settings.getByRole("group", { name: "Pairing and remote access" })).toBeVisible({ timeout: 30_000 });
  });
  // It fails when the key path the page writes changes.
  test("Settings › Configuration writes the approval policy where a real app-server started from that CODEX_HOME reads it", async () => {
    test.setTimeout(240_000);
    const { page, home } = await start();
    const box = page.getByPlaceholder("Ask anything…");
    await expect(box).toBeVisible({ timeout: 90_000 });
    await page.keyboard.press("ControlOrMeta+,");
    await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Configuration", exact: true }).click();
    const select = page.getByRole("region", { name: "Settings" }).getByRole("combobox", { name: "Approval policy" });
    await expect(select).toBeEnabled({ timeout: 30_000 });
    await select.selectOption("never");
    await expect
      .poll(async () => {
        const file = path.join(home, ".ragon", "config.toml");
        if (!fs.existsSync(file)) return false;
        return /^approval_policy\s*=\s*"never"/m.test(fs.readFileSync(file, "utf8"));
      }, { timeout: 30_000 })
      .toBe(true);
    const config = await readConfigFromRealAppServer(path.join(path.dirname(exe!), "resources", "ragon"), home, stub.url);
    expect(config.approval_policy).toBe("never");
  });
});

const languagePicker = (page: Page) =>
  page.locator(".settings-page select").filter({ has: page.locator('option[value="pt"]') });

test.describe("packaged desktop languages", () => {
  let app: DrivenApp | null = null;
  let stub: Stub;

  test.beforeEach(async () => { stub = await startStub("pong"); });
  test.afterEach(async () => {
    await closeDriven(app);
    app = null;
    await stub.close();
  });

  async function start(enabled: boolean) {
    app = await launchOverCdp(exe!, { DREAMFERENCE_VLLM_HOST: stub.url, RAGON_HIDDEN: "1" }, 45_000, home => {
      const prefs = path.join(home, ".local", "share", "dev.dreamference.ragon");
      fs.mkdirSync(prefs, { recursive: true });
      fs.writeFileSync(path.join(prefs, "prefs.json"), JSON.stringify({ welcomed: true }));
      const codex = path.join(home, ".ragon");
      fs.mkdirSync(codex);
      if (enabled) fs.writeFileSync(path.join(codex, "config.toml"), "[features]\ndesktop_languages = true\n");
    });
    await expect(app.page.locator(".new-question")).toBeVisible();
    if (enabled) {
      // The starting preference is explicit so this case also runs on non-English OS profiles.
      await app.page.evaluate(() => localStorage.setItem("ragon.language", "en"));
      await app.page.reload();
    }
    await expect(app.page.locator(".new-question")).toHaveText("New question");
    return app;
  }

  async function appearance(page: DrivenApp["page"]) {
    await page.locator(".avatar-button").click();
    await page.getByRole("menuitem", { name: /^Settings/ }).click();
    await page.getByRole("button", { name: "Appearance", exact: true }).click();
  }

  async function openWork({ browser, page }: DrivenApp) {
    const newWindow = browser.contexts()[0].waitForEvent("page");
    await page.evaluate(async () => {
      const bridge = (window as Window & { electronBridge: { sendMessageFromView(message: unknown): Promise<unknown> } }).electronBridge;
      await bridge.sendMessageFromView({ type: "window/new", view: "work" });
    });
    return newWindow;
  }

  test("shares one language between the Ask and Work windows", async () => {
    const running = await start(true);
    const { page } = running;
    const work = await openWork(running);
    await expect(work.locator(".new-thread-button")).toHaveText("New chat");
    await appearance(page);
    const languages = languagePicker(page);
    await expect(languages).toHaveCount(1);
    await expect(languages.locator("option")).toHaveCount(21, { timeout: 5_000 });
    expect(await languages.locator("option").evaluateAll(options =>
      options.slice(0, 3).map(option => (option as HTMLOptionElement).value))).toEqual(["", "en", "pt"]);
    await languages.selectOption("pt");
    await expect(page.getByRole("heading", { name: "Aparência" })).toBeVisible();
    await expect(work.locator(".new-thread-button")).toHaveText("Nova conversa");
    await languages.selectOption("ar");
    await expect(work.locator(".new-thread-button")).toHaveText("محادثة جديدة");
    await expect(work.locator(".work")).toHaveAttribute("dir", "rtl");
    await languages.selectOption("pt");
    await expect(page.getByRole("heading", { name: "Aparência" })).toBeVisible();
    await page.locator(".settings-home").click();
    await expect(page.locator(".new-question")).toHaveText("Nova pergunta");
    await expect(page.locator(".work")).toHaveAttribute("lang", "pt");
    await expect(work.locator(".work")).toHaveAttribute("lang", "pt");
  });

  test("labels the composer of a running turn in the chosen language", async () => {
    let finish = () => {};
    const held = new Promise<string>(resolve => { finish = () => resolve("pong"); });
    await stub.close();
    stub = await startStub(() => held);
    try {
      const { page } = await start(true);
      await page.evaluate(() => localStorage.setItem("ragon.language", "pt"));
      await page.reload();
      await expect(page.locator(".new-question")).toHaveText("Nova pergunta");
      const box = page.getByRole("textbox", { name: "Mensagem", exact: true });
      await box.fill("ping");
      await box.press("Enter");
      const steer = page.locator(".composer-actions .steer");
      const other = page.locator(".composer-actions .other-follow-up");
      // One of the two is the button and the other the link beside it, whichever the preference picks.
      await expect(steer).toHaveText(/^(Pôr em fila|Orientar)$/, { timeout: 60_000 });
      await expect(other).toHaveText(/^(pôr em fila|orientar)$/);
      await expect(steer).toHaveAttribute("title", / para uma nova linha\)$/);
      await expect(other).toHaveAttribute("title", /^(Enviar antes para o turno em curso|Esperar antes pelo próximo turno)$/);
      await expect(box).toHaveAttribute("placeholder", /^(Coloque em fila uma mensagem para o próximo turno…|Oriente o turno em curso…)$/);
      expect(await page.locator(".composer-card").innerText()).not.toMatch(/\b(queue|steer)\b/i);
      finish();
      await expect(steer).toHaveCount(0, { timeout: 60_000 });
    } finally {
      finish();
    }
  });

  test("translates the start screens of Ask and Work with their menus and tooltips", async () => {
    const running = await start(true);
    const { page } = running;
    await page.evaluate(() => localStorage.setItem("ragon.language", "pt"));
    await page.reload();
    await expect(page.locator(".new-question")).toHaveText("Nova pergunta");
    const work = await openWork(running);
    await expect(work.locator(".new-thread-button")).toHaveText("Nova conversa");

    for (const window of [page, work]) {
      await expect(window.locator(".sidebar-toggle")).toHaveAttribute("title", /^Ocultar barra lateral \(/);
      await expect(window.locator(".nav-button").first()).toHaveAttribute("title", /^Voltar \(/);
      const steps = window.getByRole("region", { name: "Primeiros passos" });
      await expect(steps).toContainText("0 de 3");
      await expect(steps).toContainText("Deixe o Ragon trabalhar numa pasta");
      await expect(window.locator(".sidebar-foot")).toHaveAttribute("aria-label", "Estado do nó");
      await window.locator(".add-button").click();
      await expect(window.getByRole("menuitem", { name: "Arquivos e pastas" })).toBeVisible();
      await window.keyboard.press("Escape");
      await window.locator(".model-chip").click();
      await expect(window.getByRole("menu", { name: "Modelo e esforço" })).toContainText("Selecionar modelo");
      await window.keyboard.press("Escape");
    }

    await expect(page.locator(".quick-ask")).toHaveAttribute("title", /^Perguntar sem guardar a conversa \(/);
    await expect(work.locator(".new-tab > button")).toHaveAttribute("title", "Nova aba");
    await expect(work.locator(".quick-ask")).toHaveAttribute("title", /^Pergunta rápida \(/);
    await work.locator(".project-chip").click();
    await expect(work.getByRole("searchbox", { name: "Pesquisar projetos" })).toBeVisible();
    await expect(work.getByRole("menuitem", { name: "Novo projeto" })).toBeVisible();
    await work.keyboard.press("Escape");
    await expect(work.locator(".project-chip")).toHaveText("Escolher projeto");
    await work.locator(".location-chip").click();
    await expect(work.getByRole("menu", { name: "Trabalhar em" })).toContainText("Este computador");
    await work.keyboard.press("Escape");
    await expect(work.locator(".permission-chip")).toHaveText("Pedir aprovação");
    await work.locator(".permission-chip").click();
    const permissions = work.getByRole("menu", { name: "Alterar permissões" });
    await expect(permissions).toContainText("O que o agente pode fazer?");
    await expect(permissions.getByRole("menuitemradio")).toHaveText([/^Pedir aprovação/, /^Acesso total/, /^Somente leitura/]);
    await work.keyboard.press("Escape");

    const english = /Hide sidebar|First steps|Choose project|Ask for approval|Add files|Quick question|Node status|Model and effort|Change permissions/;
    for (const window of [page, work]) {
      const shown = await window.locator("body").evaluate((body) => (body as HTMLElement).innerText + [...body.querySelectorAll("[title], [aria-label]")].map((node) => `\n${node.getAttribute("title")}\n${node.getAttribute("aria-label")}`).join(""));
      expect(shown).not.toMatch(english);
    }
  });

  test("translates every Settings page and the avatar menu", async () => {
    const { page } = await start(true);
    const read = async () => {
      await page.locator(".avatar-button").click();
      const items = page.locator('[role="menu"] [role="menuitem"]');
      await items.and(page.locator("[aria-haspopup]")).click();
      const menu = await items.allInnerTexts();
      await items.filter({ hasText: /^(Settings|Configurações)/ }).click();
      const entries = page.locator(".settings-nav button");
      await expect(entries).not.toHaveCount(0);
      const pages: string[][] = [menu.map(text => text.trim())];
      for (let index = 0; index < await entries.count(); index++) {
        // An event, not a click: in a hidden window each click waits two seconds for its frames.
        await entries.nth(index).dispatchEvent("click");
        await expect(entries.nth(index)).toHaveAttribute("aria-current", "page");
        await expect(page.locator(".settings-page h2, .settings-page h3").first()).toBeVisible();
        pages.push(await page.locator(".settings-view").evaluate(readSettingsLines));
      }
      return pages;
    };
    const english = await read();
    await page.evaluate(() => localStorage.setItem("ragon.language", "pt"));
    await page.reload();
    await expect(page.locator(".new-question")).toHaveText("Nova pergunta");
    const portuguese = await read();
    expect(portuguese).toHaveLength(english.length);
    expect(portuguese[0]).toEqual(expect.arrayContaining(["Ajuda", "Guia do usuário"]));
    // Sentences cannot be the same in both; single words and names (Git, Hooks, a font) can.
    portuguese.forEach((texts, index) => {
      const before = new Set(english[index].filter(text => text.split(" ").length > 3));
      expect(texts.filter(text => before.has(text)), `page ${index}`).toEqual([]);
    });
    expect(portuguese.flat()).toEqual(expect.arrayContaining(["Voz", "Programação", "Árvores de trabalho"]));
  });

  test("translates the command menu, the menu names, dictation and the answers of /status, /advisor and /airgapped", async () => {
    const { page } = await start(true);
    // A recording needs a microphone: this one is a silent stream of the page's own.
    await page.addInitScript(() => {
      navigator.mediaDevices.getUserMedia = async () => new AudioContext().createMediaStreamDestination().stream;
    });
    await page.evaluate(() => localStorage.setItem("ragon.language", "pt"));
    await page.reload();
    await expect(page.locator(".new-question")).toHaveText("Nova pergunta");

    if (process.platform !== "darwin") {
      await expect(page.getByRole("menubar", { name: "Menu da aplicação" }).getByRole("menuitem")).toHaveText(["Arquivo", "Editar", "Exibir", "Ajuda"]);
    }
    await expect(page.locator(".airgap-mark")).toHaveText("Isolado da rede");
    await expect(page.locator(".advisor-line")).toHaveText(/^Conselheiro: (desligado|ligado|desconhecido)/);

    await page.keyboard.press("ControlOrMeta+K");
    const palette = page.getByRole("dialog", { name: "Menu de comandos" });
    await expect(palette.getByPlaceholder("Digite um comando, uma conversa ou um projeto")).toBeFocused();
    await expect(palette.locator(".command-label").first()).toHaveText("Abrir uma nova janela");
    const rows = await palette.locator("li").evaluateAll((items) => items.map((item) => ["kind", "command-label", "command-detail"].map((name) => item.querySelector(`.${name}`)?.textContent ?? "")));
    expect(rows.length).toBe(60);
    expect(rows.flat().filter((text) => /^(Command|Chats?|Project|Settings|General|Input|Workspace)$|^(Open|Go|Toggle|Show|Close|Copy|Find|Switch|Focus|Make|Start|Mark) /.test(text))).toEqual([]);
    await palette.getByRole("textbox").fill("barra lateral");
    await expect(palette.locator(".command-label")).toHaveText(["Mostrar ou ocultar a barra lateral"]);
    await page.keyboard.press("Escape");

    const mic = page.locator(".icon.mic");
    await mic.click();
    // The app's own tooltip holds the title of the element under the pointer (titletips.ts): leave the button.
    await page.mouse.move(0, 0);
    await expect(mic).toHaveAttribute("title", "Parar e escrever o que você disse");
    await expect(mic).toHaveAttribute("aria-label", "Parar de ditar");
    await mic.click();
    await expect(mic).toHaveAttribute("aria-label", "Ditar", { timeout: 60_000 });

    const box = page.getByRole("textbox", { name: "Mensagem", exact: true });
    const answer = async (command: string, title: string) => {
      await box.fill(command);
      await box.press("Enter");
      const panel = page.getByRole("region", { name: title, exact: true });
      await expect(panel).toBeVisible({ timeout: 30_000 });
      const text = await panel.innerText();
      await panel.getByRole("button", { name: "Fechar" }).click();
      await expect(panel).toHaveCount(0);
      return text;
    };
    const status = await answer("/status", "Estado");
    for (const label of ["Modelo", "Permissões", "Pasta", "Isolamento da rede", "Conselheiro", "Contexto", "nenhum turno ainda", "Mensagens seguintes", "Conversa"]) expect(status).toContain(label);
    expect(status).not.toMatch(/Permissions|Folder|Follow-ups|none yet|no turn yet|unknown/);
    expect(await answer("/advisor", "Conselheiro")).toContain("Pergunte algo: /advisor <question>. Conselheiro: ");
    expect(await answer("/airgapped", "Isolamento da rede")).toMatch(/O isolamento da rede está (on|off) \(/);
  });

  test("gives the place and the refused permission in the chosen language", async () => {
    test.setTimeout(120_000);
    const running = await start(true);
    const { page } = running;
    await page.evaluate(() => localStorage.setItem("ragon.language", "pt"));
    await page.reload();
    await expect(page.locator(".new-question")).toHaveText("Nova pergunta");
    const box = page.getByRole("textbox", { name: "Mensagem", exact: true });
    await box.fill("/airgapped default on");
    await box.press("Enter");
    const settings = path.join(running.home, ".config", "dreamference");
    if (process.platform === "win32") {
      // Without the Windows sandbox, which a scratch profile never has, the command refuses `on`, exit 1
      // (tracker #4629): the app's notice gives the launcher's reason, as it printed it, and nothing is
      // saved. A person's file then says on.
      await expect(page.getByRole("status").filter({ hasText: /^Airgapped not changed: no Windows sandbox is set up/ })).toBeVisible({ timeout: 30_000 });
      await expect(page.getByRole("region", { name: "Isolamento da rede", exact: true })).toHaveCount(0);
      await expect(page.locator(".new-question")).toHaveText("Nova pergunta");
      expect(fs.existsSync(path.join(settings, "config.toml")), "a refused default writes no file").toBe(false);
      fs.mkdirSync(settings, { recursive: true });
      fs.writeFileSync(path.join(settings, "config.toml"), 'ragon_airgapped = "on"\n');
    } else {
      await expect(page.getByRole("region", { name: "Isolamento da rede", exact: true })).toBeVisible({ timeout: 30_000 });
      expect(fs.readFileSync(path.join(settings, "config.toml"), "utf8")).toContain('ragon_airgapped = "on"');
    }
    const work = await openWork(running);
    await expect(work.locator(".new-thread-button")).toHaveText("Nova conversa");
    // A worktree is offered only in a Git project: the folder the app proposes is made one. The app is asked
    // where that is first: its button makes the folder, and must never do so in the profile of the person here.
    const home = fs.realpathSync(running.home);
    const appHome = await page.evaluate(() =>
      (window as Window & { electronBridge: { sendMessageFromView(message: unknown): Promise<unknown> } }).electronBridge.sendMessageFromView({ type: "app/home" }));
    expect(fs.realpathSync(appHome as string), "the app's home is the scratch one").toBe(home);
    const folder = path.join(home, "Documents", "Ragon");
    fs.mkdirSync(folder, { recursive: true });
    execFileSync("git", ["init", "-q", "-b", "main"], { cwd: folder });
    execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "start"], { cwd: folder });
    await work.locator(".project-chip").click();
    await work.getByRole("menuitem", { name: "Nova tarefa numa pasta…" }).click();
    await work.getByRole("dialog").getByRole("button", { name: /^Use / }).click();
    await work.locator(".location-chip").click();
    await work.getByRole("menuitemradio", { name: "Árvore de trabalho" }).click();
    await expect(work.locator(".location-chip")).toHaveText("Árvore de trabalho");
    await work.locator(".permission-chip").click();
    const refused = work.getByRole("menuitemradio", { name: /^Acesso total/ });
    await expect(refused).toBeDisabled({ timeout: 30_000 });
    await expect(refused).toContainText("o isolamento da rede está ligado, e o Acesso total executa comandos sem a proteção que lhes retira a rede");
  });

  /** Every word of the Keyboard shortcuts page: its text, and the names and hints of its buttons. */
  async function shortcutsPage(page: DrivenApp["page"], name: string) {
    const row = page.locator(".settings-nav").getByRole("button", { name, exact: true });
    await expect(row).toBeVisible();
    await row.click();
    const main = page.locator("main.settings-page");
    await expect(main.locator("h3")).toHaveText(name);
    return main.evaluate((body) => (body as HTMLElement).innerText + [...body.querySelectorAll("[title], [aria-label], [placeholder]")]
      .map((node) => ["title", "aria-label", "placeholder"].map((attribute) => `\n${node.getAttribute(attribute) ?? ""}`).join("")).join(""));
  }

  test("translates Settings › Keyboard shortcuts with its search and its refusal", async () => {
    const { page } = await start(true);
    await page.evaluate(() => localStorage.setItem("ragon.language", "pt"));
    await page.reload();
    await expect(page.locator(".new-question")).toHaveText("Nova pergunta");
    await page.locator(".avatar-button").click();
    await page.locator(".avatar-menu").getByRole("menuitem").first().click();
    const shown = await shortcutsPage(page, "Atalhos de teclado");
    for (const words of ["Mostra ou oculta a lista de conversas.", "Limpar o terminal — terminal", "Pesquisar atalhos", "Gravar teclas", "Adicionar uma tecla"]) expect(shown).toContain(words);
    expect(shown).not.toMatch(/\b(Search|Record|Reset|Edit|Delete|Shows|Opens|Moves|Copies|Goes|chat|composer|approval|preview)\b/);
    const main = page.locator("main.settings-page");
    await main.getByRole("searchbox", { name: "Pesquisar atalhos" }).fill("barra lateral");
    await expect(main.locator(".setting-title")).toHaveText(["Mostrar ou ocultar a barra lateral"]);
    await main.getByRole("button", { name: "Adicionar uma tecla" }).click();
    await expect(main.locator(".key-line .recording")).toHaveText("Pressione as novas teclas…");
    await page.keyboard.press("ControlOrMeta+Shift+KeyV");
    await expect(main.locator(".notice")).toHaveText(/^\S+ já está em uso: Ditar$/);
  });

  test("keeps English and hides the picker with the switch omitted", async () => {
    const running = await start(false);
    const { page } = running;
    // This is the preference Admin already saves. With the switch off, Ask keeps its current UI.
    await page.evaluate(() => localStorage.setItem("ragon.language", "pt"));
    await page.reload();
    await expect(page.locator(".new-question")).toHaveText("New question");
    await appearance(page);
    // The page is drawn, and none of its lists (the two fonts have one each) offers a language.
    await expect(page.locator(".settings-page select").first()).toBeVisible();
    await expect(languagePicker(page)).toHaveCount(0);
    const shortcuts = await shortcutsPage(page, "Keyboard shortcuts");
    for (const words of ["Toggle sidebar", "Shows or hides the list of chats.", "Clear terminal — terminal", "Search shortcuts", "Record keys"]) expect(shortcuts).toContain(words);
    const work = await openWork(running);
    await expect(work.locator(".new-thread-button")).toHaveText("New chat");
  });
});

const approvalReviewSwitch = (enabled: boolean) => async () => {
  test.setTimeout(240_000);
  const safeCommand = process.platform === "win32" ? "Get-Location" : "pwd";
  const rationale = "This command only reports the working directory.";
  const reviewRequests: string[] = [];
  let requestNumber = 0;
  let nextCommand: string | null = safeCommand;
  let asked = "";
  const responder = await startStub((body) => {
    const id = `approval-fixture-${++requestNumber}`;
    const input = JSON.stringify(body.input ?? []);
    const message = (text: string) => ({
      type: "message", id, role: "assistant", content: [{ type: "output_text", text }],
    });
    if ([body.instructions, body.text].some((value) => JSON.stringify(value)?.includes("risk_level"))) {
      reviewRequests.push(input);
      return message(JSON.stringify({ risk_level: "low", user_authorization: "high", outcome: "allow", rationale }));
    }
    // Only the turn of this chat takes the command: the app's memory agent asks the same model on its own,
    // in its own folder and never with an approval, and can come first.
    const command = userTexts(body).at(-1) === asked ? nextCommand : null;
    if (!command) return message("The command turn finished.");
    nextCommand = null;
    const tools = body.tools as { name?: string }[] | undefined;
    const unified = tools?.some((tool) => tool.name === "exec_command");
    return {
      type: "function_call", id, call_id: id,
      name: unified ? "exec_command" : "shell_command",
      arguments: JSON.stringify({
        [unified ? "cmd" : "command"]: command,
        ...(command !== safeCommand ? { sandbox_permissions: "require_escalated", justification: "The fixture requests execution outside the sandbox." } : {}),
      }),
    };
  });
  let launched: DrivenApp | null = null;
  try {
    expect(exe, "no packaged app: run npm run package first").not.toBeNull();
    launched = await launchOverCdp(exe!, { DREAMFERENCE_VLLM_HOST: responder.url, RAGON_HIDDEN: "1" }, 90_000, (home) => {
      const prefs = path.join(home, ".local", "share", "dev.dreamference.ragon");
      fs.mkdirSync(prefs, { recursive: true });
      fs.writeFileSync(path.join(prefs, "prefs.json"), JSON.stringify({ welcomed: true }));
      const ragon = path.join(home, ".ragon");
      fs.mkdirSync(path.join(ragon, "rules"), { recursive: true });
      fs.writeFileSync(path.join(ragon, "config.toml"), `[features]
approve_for_me = ${enabled}
code_mode = false
`);
      fs.writeFileSync(path.join(ragon, "rules", "default.rules"), `prefix_rule(pattern=[${JSON.stringify(safeCommand)}], decision="prompt", justification="The fixture asks before inspecting the folder.")
`);
    }, (home) => ["--work", "--cwd", home]);
    const { page } = launched;
    const permissions = page.getByRole("button", { name: /^Change permissions/ });
    await permissions.click();
    const auto = page.getByRole("menuitemradio", { name: /^Approve for me/ });
    if (enabled) {
      await expect(auto).toBeEnabled();
      await auto.click();
    } else {
      await expect(page.getByRole("menuitemradio", { name: /^Ask for approval/ })).toBeVisible();
      await expect(auto).toHaveCount(0);
      await page.keyboard.press("Escape");
    }
    const composer = page.getByRole("textbox", { name: "Message", exact: true });
    const send = async (prompt: string) => {
      asked = prompt;
      await composer.fill(prompt);
      await page.keyboard.press("Enter");
    };
    // The card in the chat. (`data-approval-requested` on the page only says that a notification opened this window.)
    const approval = page.locator(".approval").filter({ hasText: "Run this command?" });
    await send("Report the fixture's working directory.");
    if (!enabled) {
      await expect(approval).toBeVisible({ timeout: 60_000 });
      await expect(approval.locator("pre")).toContainText(safeCommand);
      await expect(approval.getByRole("button", { name: "Allow once" })).toBeEnabled();
      expect(reviewRequests).toHaveLength(0);
      return;
    }
    await expect(page.getByRole("status").filter({ hasText: rationale })).toContainText(/approved.*low risk/i, { timeout: 60_000 });
    await expect(page.getByText("The command turn finished.", { exact: true })).toBeVisible();
    await expect(approval).toHaveCount(0);
    expect(reviewRequests).toHaveLength(1);
    expect(responder.requests.some((body) => (body.input as { type: string; output?: unknown }[] | undefined)?.some((item) =>
      item.type === "function_call_output" && JSON.stringify(item.output).includes(path.basename(launched!.home))))).toBe(true);
    nextCommand = process.platform === "win32" ? "Write-Output approval-fixture" : "echo approval-fixture";
    await send("Request the fixture command with elevated permissions.");
    await expect(approval).toBeVisible({ timeout: 60_000 });
    await expect(approval.locator("pre")).toContainText("approval-fixture");
    await expect(approval.getByText("The fixture requests execution outside the sandbox.")).toBeVisible();
    expect(reviewRequests).toHaveLength(1);
  } finally {
    await closeDriven(launched);
    await responder.close();
  }
};
test("packaged approval review switch off", approvalReviewSwitch(false));
test("packaged approval review switch on", approvalReviewSwitch(true));

test.describe("desktop update notice", () => {
  const available = "999.0.0";
  const versionPath = "/ragon/v1/version";
  let node: Stub | undefined;
  let app: DrivenApp | null = null;

  test.afterEach(async () => {
    await closeDriven(app);
    app = null;
    await node?.close();
    node = undefined;
  });

  async function launch(version: string, enabled?: boolean, executable = exe!, args: string[] = [], env: NodeJS.ProcessEnv = {}) {
    node = await startStub("pong", "ci", version);
    app = await launchOverCdp(executable, { DREAMFERENCE_VLLM_HOST: node.url, RAGON_HIDDEN: "1", ...env }, 60_000, (home) => {
      const prefs = path.join(home, ".local", "share", "dev.dreamference.ragon");
      const config = path.join(home, ".ragon");
      fs.mkdirSync(prefs, { recursive: true });
      fs.mkdirSync(config, { recursive: true });
      fs.writeFileSync(path.join(prefs, "prefs.json"), JSON.stringify({ welcomed: true }));
      if (enabled !== undefined) {
        fs.writeFileSync(path.join(config, "config.toml"), `[features]\ndesktop_update_notice = ${enabled}\n`);
      }
    }, () => args);
    await expect(app.page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 60_000 });
    return app.page;
  }

  test("asks the selected node and offers the update command when enabled", async () => {
    const page = await launch(available, true);
    await expect(page.getByText(`Ragon ${available} is available.`, { exact: false })).toBeVisible({ timeout: 10_000 });
    expect(node?.versionRequests).toEqual([versionPath]);
    const action = page.getByRole("button", { name: "Copy update command" });
    await expect(action).toHaveCount(1);
  });

  test("Copy update command says it copied", async () => {
    const own = await needsOwnClipboard();
    try {
      const page = await launch(available, true, exe!, own.args, own.env);
      await page.getByRole("button", { name: "Copy update command" }).click();
      await expect(page.getByText("Update command copied.")).toBeVisible();
    } finally {
      // The app goes before its X server.
      await closeDriven(app);
      app = null;
      await own.end();
    }
  });

  async function expectQuiet(enabled?: boolean): Promise<void> {
    const page = await launch(available, enabled);
    expect(node?.versionRequests).toEqual([]);
    await expect(page.getByRole("button", { name: "Copy update command" })).toHaveCount(0);
  }

  test("stays quiet with the switch unset", () => expectQuiet());
  test("stays quiet with the switch off", () => expectQuiet(false));

  test("clears the notice when the installed app reaches the node version", async () => {
    // When supplied, this is a second package with the same code and a newer version stamp.
    const updated = process.env.RAGON_UPDATED_GATE_APP;
    const executable = updated ?? exe!;
    const version = appVersionLine(executable).replace(/^Ragon /, "");
    if (updated) expect(appVersionLine(exe!)).not.toBe(appVersionLine(updated));
    const page = await launch(version, true, executable);
    expect(node?.versionRequests).toEqual([versionPath]);
    await expect(page.getByRole("button", { name: "Copy update command" })).toHaveCount(0);
  });
});
