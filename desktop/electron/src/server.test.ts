// The app-server's process as AppServer runs it, against a stand-in `ragon` (test-ragon.ts).

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { ForView } from "./api";
import { AppServer } from "./server";
import { nodeScript } from "./test-ragon";

describe("the app-server's process", () => {
  const saved = { CODEX_HOME: process.env.CODEX_HOME, RAGON_BIN: process.env.RAGON_BIN };
  afterEach(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  });

  it.skipIf(process.platform === "win32")("closing its input throws nothing in this process", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-closed-"));
    process.env.CODEX_HOME = path.join(dir, "home");
    // Closes its stdin and lives on a while, as a server going down does.
    process.env.RAGON_BIN = nodeScript(dir, "ragon", 'require("fs").closeSync(0); setTimeout(() => {}, 3000);\n');
    const server = new AppServer(null, { deliver: () => {}, busyChanged: () => {} });
    const uncaught: unknown[] = [];
    const record = (error: unknown) => uncaught.push(error);
    process.on("uncaughtException", record);
    try {
      server.start();
      await new Promise((resolve) => setTimeout(resolve, 500));
      await server.send({ id: 1, method: "initialize", params: { clientInfo: { name: "test", version: "0" } } }).catch(() => undefined);
      await new Promise((resolve) => setTimeout(resolve, 200));
      expect(uncaught).toEqual([]);
    } finally {
      process.off("uncaughtException", record);
      server.stop();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it.skipIf(process.platform === "win32")("delivers trailing stderr and protocol lines flushed after exit", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-post-exit-"));
    process.env.CODEX_HOME = path.join(dir, "home");
    // A helper inherits stdout/stderr briefly while the main process exits right away, so `exit`
    // fires deterministically before the trailing lines flush and stdio closes.
    process.env.RAGON_BIN = nodeScript(
      dir,
      "ragon",
      [
        'const { spawn } = require("child_process");',
        'spawn(process.execPath, ["-e", \'setTimeout(() => { process.stderr.write("launcher crash detail\\\\n"); process.stdout.write("{\\\\"jsonrpc\\\\":\\\\"2.0\\\\",\\\\"method\\\\":\\\\"bye\\\\"}\\\\n"); }, 40);\'], { stdio: "inherit" });',
        "process.exit(1);",
      ].join("\n") + "\n",
    );
    const delivered: ForView[] = [];
    const server = new AppServer(null, { deliver: (msg) => delivered.push(msg), busyChanged: () => {} });
    try {
      server.start();
      for (let i = 0; i < 100 && delivered.length < 3; i++) {
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
      const exitIndex = delivered.findIndex((m) => m.channel === "work://exit" && m.payload === 1);
      const stderrIndex = delivered.findIndex((m) => m.channel === "work://stderr" && m.payload === "launcher crash detail");
      const msgIndex = delivered.findIndex(
        (m) => m.channel === "work://message" && JSON.stringify(m.payload) === '{"jsonrpc":"2.0","method":"bye"}',
      );
      expect(exitIndex).toBeGreaterThanOrEqual(0);
      expect(stderrIndex).toBeGreaterThan(exitIndex);
      expect(msgIndex).toBeGreaterThan(exitIndex);
    } finally {
      server.stop();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
