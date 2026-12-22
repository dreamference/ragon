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
import { expect, test } from "@playwright/test";
import { FuseState, FuseV1Options, getCurrentFuseWire } from "@electron/fuses";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { closeDriven, launchOverCdp, stopApp, type DrivenApp } from "./debug-port";
import { binName, homeEnv, readConfigFromRealAppServer, writeBin } from "./node-bin";
import { startStub, type Stub } from "./real-stub";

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

  const start = async (extraEnv: Record<string, string> = {}): Promise<DrivenApp> => {
    // The first-run page (its own spec) is marked seen; everything else the real app decides.
    const welcomed = (home: string) => {
      const prefs = path.join(home, ".local", "share", "dev.dreamference.ragon");
      fs.mkdirSync(prefs, { recursive: true });
      fs.mkdirSync(path.join(home, ".ragon"), { recursive: true });
      fs.writeFileSync(path.join(prefs, "prefs.json"), JSON.stringify({ welcomed: true }));
    };
    app = await launchOverCdp(exe!, { DREAMFERENCE_VLLM_HOST: stub.url, RAGON_HIDDEN: "1", ...extraEnv }, 90_000, welcomed);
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
