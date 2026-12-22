// The desktop window's first account and sign-out, end to end (fake-tests audit row 104): the real
// account messages (ipc-account.ts), the real `ragon app-server` and `ragon login status --json`, and
// the shipped accounts service behind the shipped model gate (e2e/real-accounts-gate.py). Only the
// model server behind the gate is a stand-in, and no model is asked anything.
//
// Opt in with RAGON_REAL_GATE_PYTHON=<a python that imports this checkout's dreamference> and
// RAGON_REAL_BIN (or `ragon` on PATH); the Linux desktop job of release-build.yml sets all of it.
// With the first one set, a missing ragon fails the run instead of skipping.

import { spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { startStub, type Stub } from "../e2e/real-stub";
import type { AccountState } from "./account";
import { AdminSession } from "./admin-connection";
import { CompanyLogin } from "./company-login";
import { accountMessage, type AccountIpc } from "./ipc-account";
import { realRagon } from "./real-ragon";
import { AppServer } from "./server";

const PYTHON = process.env.RAGON_REAL_GATE_PYTHON ?? "";
const REPO = path.resolve(__dirname, "../../..");
const PASSWORD = "scratch-first-account-1";

describe.skipIf(PYTHON === "" || process.platform !== "linux")("first account and sign-out against a real node with accounts", () => {
  const saved = { ...process.env };
  let ragon = "";
  let home = "";
  let codexHome = "";
  let gateUrl = "";
  let model: Stub;
  let gate: ChildProcess;
  let server: AppServer;
  let ipc: AccountIpc;

  const state = () => accountMessage({ type: "account/state" }, ipc) as Promise<AccountState>;
  const signIn = (mode: "create" | "signIn", password = PASSWORD) =>
    accountMessage({ type: "account/signIn", mode, username: "ann", password }, ipc);
  const signOut = () => accountMessage({ type: "account/signOut" }, ipc);
  const storedAuth = () => {
    const file = path.join(codexHome, "auth.json");
    return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
  };

  /** What the node itself says: the sessions of `ann`, seen through a session of this test's own. */
  async function observer(): Promise<() => Promise<number>> {
    const grant = await fetch(`${gateUrl}/oauth/token`, {
      method: "POST",
      headers: { "Content-Type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ grant_type: "password", username: "ann", password: PASSWORD, client_id: "codex-cli" }),
    });
    expect(grant.status).toBe(200);
    const { access_token: token } = (await grant.json()) as { access_token: string };
    return async () => {
      const answer = await fetch(`${gateUrl}/ragon/v1/users/me/sessions`, { headers: { Authorization: `Bearer ${token}` } });
      expect(answer.status).toBe(200);
      const body = (await answer.json()) as unknown[] | { sessions: unknown[] };
      return (Array.isArray(body) ? body : body.sessions).length;
    };
  }

  /** Starts the app's own server and does the handshake the window does. */
  async function startServer(): Promise<void> {
    server = new AppServer(null, { deliver: () => {}, busyChanged: () => {} });
    server.start();
    const hello = (await server.request("initialize", { clientInfo: { name: "test", version: "0" } })) as { error?: unknown };
    expect(hello.error).toBeUndefined();
    await server.send({ method: "initialized" });
    ipc.server = server;
  }

  beforeAll(async () => {
    const found = realRagon();
    if (!found) throw new Error("RAGON_REAL_GATE_PYTHON is set but there is no ragon (RAGON_REAL_BIN or PATH)");
    ragon = found;
    home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-account-")));
    codexHome = path.join(home, ".ragon");
    fs.mkdirSync(codexHome);
    fs.mkdirSync(path.join(home, "run"), { mode: 0o700 });
    // This machine's own Ragon settings, node and server must not reach the launcher or the node.
    for (const name of Object.keys(process.env)) {
      if (/^(DREAMFERENCE|RAGON|CODEX|OPENAI|XDG)_/.test(name)) delete process.env[name];
    }
    Object.assign(process.env, { HOME: home, CODEX_HOME: codexHome, XDG_RUNTIME_DIR: path.join(home, "run"), LANG: "en_US.UTF-8", RAGON_BIN: ragon });
    delete process.env.LC_ALL;
    delete process.env.LC_MESSAGES;

    model = await startStub("");
    gate = spawn(PYTHON, [path.join(REPO, "desktop/electron/e2e/real-accounts-gate.py"), new URL(model.url).port], {
      env: { ...process.env, PYTHONPATH: REPO, PYTHONDONTWRITEBYTECODE: "1" },
      stdio: ["ignore", "pipe", "pipe"],
    });
    let errors = "";
    gate.stderr!.on("data", (chunk) => (errors += String(chunk)));
    gateUrl = await new Promise<string>((resolve, reject) => {
      createInterface({ input: gate.stdout! }).on("line", (line) => line.startsWith("GATE ") && resolve(line.slice(5)));
      gate.on("exit", () => reject(new Error(`the node did not start: ${errors.slice(-600)}`)));
    });
    process.env.DREAMFERENCE_VLLM_HOST = gateUrl;

    ipc = {
      server: { request: () => Promise.reject(new Error("not started")) },
      ragon: () => ragon,
      locale: () => "en-US",
      session: new AdminSession(() => codexHome, codexHome),
      companyLogin: new CompanyLogin(async () => {}),
    };
    await startServer();
  }, 120_000);

  afterAll(() => {
    server?.stop();
    gate?.kill();
    void model?.close();
    for (const name of Object.keys(process.env)) if (!(name in saved)) delete process.env[name];
    Object.assign(process.env, saved);
    fs.rmSync(home, { recursive: true, force: true });
  });

  // The cases are one person's story, in order.
  it("asks for the first account on a node that has none", async () => {
    expect(await state()).toMatchObject({ reachable: true, accounts: true, setup: true, local: true, signedIn: false, user: null });
    expect(storedAuth()).toBe("");
  }, 60_000);

  it("creates it as the node's admin and shows it signed in", async () => {
    expect(await signIn("create")).toMatchObject({ ok: true, username: "ann", role: "admin" });
    expect(await state()).toMatchObject({ setup: false, signedIn: true, user: "ann", role: "admin", apiKey: false });
    expect(storedAuth()).toContain("refresh_token");
  }, 90_000);

  it("signs out through the running server, here and on the node", async () => {
    const sessions = await observer();
    expect(await sessions()).toBe(2);
    expect(await signOut()).toEqual({ ok: true, message: null });
    expect(await state()).toMatchObject({ setup: false, signedIn: false, user: null });
    expect(storedAuth()).not.toContain("refresh_token");
    await expect.poll(sessions, { timeout: 15_000 }).toBe(1);
  }, 90_000);

  it("signs in again, and refuses a wrong password", async () => {
    expect(await signIn("signIn", `${PASSWORD}-wrong`)).toMatchObject({ ok: false, code: -32001 });
    expect(await state()).toMatchObject({ signedIn: false });
    expect(await signIn("signIn")).toMatchObject({ ok: true, username: "ann", role: "admin" });
    expect(await state()).toMatchObject({ signedIn: true, user: "ann" });
  }, 90_000);

  it("signs out through `ragon logout` when the server is gone, here and on the node", async () => {
    const sessions = await observer();
    const before = await sessions();
    server.stop();
    expect(await signOut()).toEqual({ ok: true, message: null });
    expect(await state()).toMatchObject({ signedIn: false, user: null });
    expect(storedAuth()).not.toContain("refresh_token");
    await expect.poll(sessions, { timeout: 15_000 }).toBe(before - 1);
  }, 90_000);
});
