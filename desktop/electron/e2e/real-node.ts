// A REAL node for the desktop's end-to-end tests: a scratch HOME and CODEX_HOME driven by the shipped
// `ragon` and `ragon-admin` programs (their accounts service and `ragon app-server`), with no stand-in
// that always answers. The programs come from RAGON_E2E_REAL_DIR (a folder holding `ragon` and
// `ragon-admin`, for example a release candidate's), else from PATH. The spec skips unless
// RAGON_E2E_REAL_NODE=1 (the release check and the desktop-real-node workflow set it).
import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect, type Page } from "@playwright/test";

import { closeApp, launch } from "./apps";
import { main } from "./backlog-session";
import { homeEnv } from "./node-bin";

function onPath(name: string): string | null {
  for (const dir of (process.env.PATH ?? "").split(path.delimiter).filter(Boolean)) {
    const candidate = path.join(dir, name);
    if (fs.existsSync(candidate)) return candidate;
  }
  return null;
}

export const enabled = process.env.RAGON_E2E_REAL_NODE === "1";

function program(name: string): string {
  const dir = process.env.RAGON_E2E_REAL_DIR;
  const found = dir ? path.join(dir, name) : onPath(name);
  if (!found || !fs.existsSync(found)) throw new Error(`no real ${name}: set RAGON_E2E_REAL_DIR to the folder holding it`);
  return found;
}

export interface RealNode {
  home: string;
  env: Record<string, string>;
  /** Runs `ragon-admin <args>` on this node, `input` on its standard input (the password prompts). */
  admin: (args: string[], input?: string) => string;
  /** The gate (accounts service + model gate) is up on this loopback URL. */
  gate: string;
  close: () => Promise<void>;
}

const repo = path.resolve(__dirname, "..", "..", "..");

/** Starts real/gate.py with the node's HOME; resolves with the gate's loopback URL and the child. */
async function startGate(env: Record<string, string>, home: string): Promise<{ url: string; child: ChildProcess }> {
  const python = process.env.RAGON_E2E_PYTHON ?? "python3";
  const child = spawn(python, [path.join(__dirname, "real", "gate.py"), home], {
    env: { ...env, PYTHONPATH: repo }, stdio: ["pipe", "pipe", "pipe"],
  });
  let err = "";
  child.stderr!.on("data", (chunk) => (err += chunk));
  const line = await new Promise<string>((resolve, reject) => {
    let out = "";
    child.stdout!.on("data", (chunk) => {
      out += chunk;
      if (out.includes("\n")) resolve(out);
    });
    child.on("exit", () => reject(new Error(`the gate exited: ${err.slice(-500)}`)));
  });
  return { url: `http://127.0.0.1:${JSON.parse(line).port}`, child };
}

export async function scratchNode(): Promise<RealNode> {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-real-node-"));
  const ragon = program("ragon");
  const adminBin = program("ragon-admin");
  const env: Record<string, string> = {
    ...(process.env as Record<string, string>),
    ...homeEnv(home),
    CODEX_HOME: path.join(home, ".ragon"),
    RAGON_BIN: ragon,
    RAGON_ADMIN: adminBin,
    RAGON_HIDDEN: "1",
  };
  fs.mkdirSync(env.CODEX_HOME, { recursive: true });
  const run = (args: string[], input = "") => {
    const done = spawnSync(adminBin, args, { env, input, encoding: "utf8", timeout: 120_000 });
    if (done.status !== 0) throw new Error(`ragon-admin ${args.join(" ")} exited ${done.status}: ${(done.stderr || done.stdout).slice(-400)}`);
    return done.stdout;
  };
  // This scratch machine is the primary of its own node: an identity, the accounts store, a service key.
  // Never `node enable`: that advertises the machine on the local network.
  run(["node", "id"]);
  run(["node", "primary", "--self"]);
  const gate = await startGate(env, home);
  env.DREAMFERENCE_VLLM_HOST = gate.url;
  return {
    home,
    env,
    gate: gate.url,
    admin: run,
    close: async () => {
      gate.child.stdin!.end();
      gate.child.kill();
      fs.rmSync(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
    },
  };
}

/** Starts the desktop app (the built main process) against `node`, and waits for its first window. */
export async function openApp(node: RealNode): Promise<{ page: Page; close: () => Promise<void> }> {
  const app = await launch({ args: [main], env: node.env });
  const page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  return { page, close: () => closeApp(app) };
}

export async function expectSignedInAs(page: Page, user: string): Promise<void> {
  await expect(page.locator(".account-gate")).toHaveCount(0, { timeout: 60_000 });
  // The first-run welcome page lies over the avatar: open its menu by the click event, not by pointer.
  await page.getByRole("button", { name: "Account" }).dispatchEvent("click");
  await expect(page.locator(".avatar-menu .account-line")).toContainText(user);
}
