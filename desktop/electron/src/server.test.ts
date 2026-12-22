// The app-server's process as AppServer runs it, against a stand-in `ragon` (test-ragon.ts).

import { execFileSync } from "node:child_process";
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
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-post-exit-it's "));
    process.env.CODEX_HOME = path.join(dir, "home");
    // A helper inherits stdout/stderr while the main process exits right away, and writes only once
    // the test has seen `exit` (the file `go`), so the lines are always trailing ones.
    const go = path.join(dir, "go");
    const standIn = path.join(dir, "ragon");
    fs.writeFileSync(
      standIn,
      [
        "#!/bin/sh",
        '[ "$1" = warm ] && exit 0',
        // The folder from "$0", never written into the script: a temporary path may hold a quote.
        'd=$(dirname "$0")',
        "(",
        '  while [ ! -e "$d/go" ]; do [ -d "$d" ] || exit 0; sleep 0.02; done',
        "  echo 'launcher crash detail' >&2",
        `  echo '{"jsonrpc":"2.0","method":"bye"}'`,
        ") &",
        "exit 1",
      ].join("\n") + "\n",
      { mode: 0o755 },
    );
    // macOS holds back the first run of a newly written file: under the whole suite, 2 to 3 s, more
    // than the wait below. That one run is paid for here.
    execFileSync(standIn, ["warm"]);
    process.env.RAGON_BIN = standIn;
    const delivered: ForView[] = [];
    const server = new AppServer(null, {
      deliver: (msg) => {
        delivered.push(msg);
        if (msg.channel === "work://exit") fs.writeFileSync(go, "");
      },
      busyChanged: () => {},
    });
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

  it("refuses PATH and local install fallbacks when bundledOnly is enabled and resources/ragon is missing", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-server-bundled-only-"));
    const resources = path.join(dir, "resources");
    const pathBin = path.join(dir, "bin");
    const home = path.join(dir, "home");
    const localBin = path.join(home, ".local", "bin");
    const exeName = process.platform === "win32" ? "ragon.exe" : "ragon";
    fs.mkdirSync(resources, { recursive: true });
    fs.mkdirSync(pathBin, { recursive: true });
    fs.mkdirSync(localBin, { recursive: true });
    fs.writeFileSync(path.join(pathBin, exeName), "#!/bin/sh\n", { mode: 0o755 });
    fs.writeFileSync(path.join(localBin, exeName), "#!/bin/sh\n", { mode: 0o755 });
    const prevPath = process.env.PATH;
    const prevHome = process.env.HOME;
    const prevInstall = process.env.RAGON_INSTALL_DIR;
    delete process.env.RAGON_BIN;
    process.env.PATH = pathBin;
    process.env.HOME = home;
    process.env.RAGON_INSTALL_DIR = localBin;
    process.env.CODEX_HOME = path.join(home, ".ragon");
    const server = new AppServer(resources, { deliver: () => {}, busyChanged: () => {} }, { bundledOnly: true });
    try {
      expect(() => server.start()).toThrow(/ragon is not installed/);
    } finally {
      server.stop();
      if (prevPath === undefined) delete process.env.PATH;
      else process.env.PATH = prevPath;
      if (prevHome === undefined) delete process.env.HOME;
      else process.env.HOME = prevHome;
      if (prevInstall === undefined) delete process.env.RAGON_INSTALL_DIR;
      else process.env.RAGON_INSTALL_DIR = prevInstall;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
