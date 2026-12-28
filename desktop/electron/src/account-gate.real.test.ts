// The desktop window's first account and sign-out, end to end (fake-tests audit row 104): the real
// account messages (ipc-account.ts), the real `ragon app-server` and `ragon login status --json`, and
// the shipped accounts service behind the shipped model gate (e2e/real-accounts-gate.py). Only the
// model server behind the gate is a stand-in, and no model is asked anything.
//
// Opt in with RAGON_REAL_GATE_PYTHON=<a python that imports this checkout's dreamference> and
// RAGON_REAL_BIN (or `ragon` on PATH); the Linux desktop job of release-build.yml sets all of it.
// With the first one set, a missing ragon fails the run instead of skipping.

import { spawn, type ChildProcess } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { startStub, type Stub } from "../e2e/real-stub";
import type { AccountState } from "./account";
import { AdminSession } from "./admin-connection";
import { SignInFollower } from "./signin-follow";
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
  let model: Stub | undefined;
  let gate: ChildProcess | undefined;
  let server: AppServer | undefined;
  let ipc: AccountIpc;

  const state = () => accountMessage({ type: "account/state" }, ipc) as Promise<AccountState>;
  const signIn = (mode: "create" | "signIn", password = PASSWORD) =>
    accountMessage({ type: "account/signIn", mode, username: "ann", password }, ipc);
  const signOut = () => accountMessage({ type: "account/signOut" }, ipc);
  const storedAuth = () => {
    const file = path.join(codexHome, "auth.json");
    return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
  };

  /** A question to the gate itself, over TLS with the node's own authority. */
  const asked = (method: string, route: string, headers: Record<string, string>, body?: string) =>
    new Promise<{ status: number; body: unknown }>((resolve, reject) => {
      const ca = fs.readFileSync(path.join(home, ".local", "share", "dreamference", "tls", "ca.pem"));
      https.request(`${gateUrl}${route}`, { method, headers, ca }, (answer) => {
        let text = "";
        answer.setEncoding("utf8").on("data", (chunk) => (text += chunk)).on("end", () => resolve({ status: answer.statusCode ?? 0, body: JSON.parse(text) }));
      }).on("error", reject).end(body);
    });

  /** The yes to the window's question about the one primary it found. */
  async function confirmed(): Promise<void> {
    const found = (await state()).firstTrust;
    expect(found).toMatchObject({ id: expect.any(String), certificate: expect.stringMatching(/^[0-9a-f]{64}$/) });
    expect(await accountMessage({ type: "account/usePrimary", choice: found!.id, certificate: found!.certificate, replace: "no" }, ipc)).toMatchObject({ ok: true });
    expect((await state()).firstTrust).toBeNull();
  }

  /** Seeds an existing account and keeps its session as the independent observer. */
  async function seedAccount(): Promise<() => Promise<number>> {
    const grant = await asked("POST", "/ragon/v1/users", { "Content-Type": "application/json" },
      JSON.stringify({ username: "ann", password: PASSWORD, client_id: "codex-cli" }));
    expect(grant.status).toBe(200);
    const { access_token: token } = grant.body as { access_token: string };
    return async () => {
      const answer = await asked("GET", "/ragon/v1/users/me/sessions", { Authorization: `Bearer ${token}` });
      expect(answer.status).toBe(200);
      const body = answer.body as unknown[] | { sessions: unknown[] };
      return (Array.isArray(body) ? body : body.sessions).length;
    };
  }

  /** Starts the app's own server and does the handshake the window does. */
  async function startServer(): Promise<AppServer> {
    const started = new AppServer(null, { deliver: () => {}, busyChanged: () => {} });
    server = started;
    started.start();
    const hello = (await started.request("initialize", { clientInfo: { name: "test", version: "0" } })) as { error?: unknown };
    expect(hello.error).toBeUndefined();
    await started.send({ method: "initialized" });
    ipc.server = started;
    return started;
  }

  beforeEach(async () => {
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
    const node = spawn(PYTHON, [path.join(REPO, "desktop/electron/e2e/real-accounts-gate.py"), new URL(model.url).port], {
      env: { ...process.env, PYTHONPATH: REPO, PYTHONDONTWRITEBYTECODE: "1" },
      stdio: ["ignore", "pipe", "pipe"],
    });
    gate = node;
    let errors = "";
    node.stderr!.on("data", (chunk) => (errors += String(chunk)));
    gateUrl = await new Promise<string>((resolve, reject) => {
      createInterface({ input: node.stdout! }).on("line", (line) => line.startsWith("GATE ") && resolve(line.slice(5)));
      node.once("error", reject);
      node.once("exit", () => reject(new Error(`the node did not start: ${errors.slice(-600)}`)));
    });
    process.env.DREAMFERENCE_VLLM_HOST = gateUrl;

    ipc = {
      server: { request: () => Promise.reject(new Error("not started")) },
      ragon: () => ragon,
      locale: () => "en-US",
      session: new AdminSession(() => codexHome, codexHome),
      companyLogin: new CompanyLogin(async () => {}),
      stopServer: () => server?.stop(),
      follower: new SignInFollower({ server: { request: () => Promise.reject(new Error("not started")) }, home: () => codexHome, load: () => null }),
    };
  }, 120_000);

  afterEach(async () => {
    try {
      await server?.stop();
    } finally {
      if (gate?.pid && gate.exitCode === null && gate.signalCode === null) {
        const exited = once(gate, "close");
        gate.kill();
        await exited;
      }
      await model?.close();
      for (const name of Object.keys(process.env)) if (!(name in saved)) delete process.env[name];
      Object.assign(process.env, saved);
      if (home) fs.rmSync(home, { recursive: true, force: true });
      server = gate = model = undefined;
      home = "";
    }
  });

  it("asks for the first account on a node that has none", async () => {
    expect(await state()).toMatchObject({ reachable: true, accounts: true, setup: true, local: true, signedIn: false, user: null });
    expect(storedAuth() === "").toBe(true);
  }, 60_000);

  it("creates it as the node's admin and shows it signed in", async () => {
    await confirmed();
    await startServer();
    expect(await signIn("create")).toMatchObject({ ok: true, username: "ann", role: "admin" });
    expect(await state()).toMatchObject({ setup: false, signedIn: true, user: "ann", role: "admin", apiKey: false });
    expect(storedAuth().includes("refresh_token")).toBe(true);
  }, 90_000);

  it("signs in as an existing admin and refuses a wrong password", async () => {
    await seedAccount();
    await confirmed();
    await startServer();
    // Its answer names the node's own pause and not whether the password was right (#1193).
    expect(await signIn("signIn", `${PASSWORD}-wrong`)).toMatchObject({ ok: false, code: -32006, message: expect.stringMatching(/paused for \d+ s\./) });
    // The right password gets the same answer during the pause: the first one said nothing about the wrong one.
    expect(await signIn("signIn")).toMatchObject({ ok: false, code: -32006, message: expect.stringMatching(/paused for \d+ s\./) });
    expect(await state()).toMatchObject({ signedIn: false });
    // The node takes no password for a second after a wrong one (specs/DREAMFERENCE_AUTH.md, web sign-in throttle).
    await expect.poll(() => signIn("signIn"), { timeout: 15_000 }).toMatchObject({ ok: true, username: "ann", role: "admin" });
    expect(await state()).toMatchObject({ setup: false, signedIn: true, user: "ann", role: "admin" });
  }, 90_000);

  it("signs out through the running server, here and on the node", async () => {
    const sessions = await seedAccount();
    await confirmed();
    const started = await startServer();
    expect(await signIn("signIn")).toMatchObject({ ok: true });
    expect(await sessions()).toBe(2);

    const request = vi.spyOn(started, "request");
    expect(await signOut()).toEqual({ ok: true, message: null });
    const logout = request.mock.calls.findIndex(([method]) => method === "account/logout");
    expect(logout).toBeGreaterThanOrEqual(0);
    await expect(request.mock.results[logout].value).resolves.not.toHaveProperty("error");
    expect(started.running).toBe(true);
    expect(await state()).toMatchObject({ setup: false, signedIn: false, user: null });
    expect(storedAuth().includes("refresh_token")).toBe(false);
    await expect.poll(sessions, { timeout: 15_000 }).toBe(1);
  }, 90_000);

  it("signs out through `ragon logout` when the server is gone, here and on the node", async () => {
    const sessions = await seedAccount();
    await confirmed();
    const started = await startServer();
    expect(await signIn("signIn")).toMatchObject({ ok: true });
    expect(await sessions()).toBe(2);

    started.stop();
    await expect.poll(() => started.running).toBe(false);
    expect(await signOut()).toEqual({ ok: true, message: null });
    expect(await state()).toMatchObject({ signedIn: false, user: null });
    expect(storedAuth().includes("refresh_token")).toBe(false);
    await expect.poll(sessions, { timeout: 15_000 }).toBe(1);
  }, 90_000);
});
