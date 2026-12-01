import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { netbirdCandidates, netbirdPath } from "./netbird";

const repo = path.resolve(__dirname, "../../..");

describe("NetBird's fixed paths (REMOTE_ACCESS row R10, T10)", () => {
  it("lists every path per platform", () => {
    expect(netbirdCandidates("linux", "/r")).toEqual(["/r/usr/local/bin/netbird"]);
    expect(netbirdCandidates("macos", "/r")).toEqual(["/r/usr/local/bin/netbird", "/r/Applications/NetBird.app/Contents/MacOS/netbird"]);
    expect(netbirdCandidates("windows", "/r")).toEqual(["/r/ProgramFiles\\Ragon\\NetBird\\netbird.exe", "/r/ProgramFiles\\NetBird\\netbird.exe"]);
    expect(netbirdCandidates("windows", undefined, "D:\\PF")).toEqual(["D:\\PF\\Ragon\\NetBird\\netbird.exe", "D:\\PF\\NetBird\\netbird.exe"]);
  });

  it("finds NetBird under the root with an empty PATH, and a netbird only on PATH does not count", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-nb-"));
    const savedPath = process.env.PATH;
    try {
      const onPath = path.join(dir, "pathdir");
      fs.mkdirSync(onPath);
      fs.writeFileSync(path.join(onPath, "netbird"), "#!/bin/sh\n", { mode: 0o755 });
      process.env.PATH = onPath;
      expect(netbirdPath("linux", path.join(dir, "root"))).toBeNull();
      const fixed = path.join(dir, "root/usr/local/bin");
      fs.mkdirSync(fixed, { recursive: true });
      fs.writeFileSync(path.join(fixed, "netbird"), "#!/bin/sh\n", { mode: 0o755 });
      process.env.PATH = "";
      expect(netbirdPath("linux", path.join(dir, "root"))).toBe(path.join(fixed, "netbird"));
    } finally {
      process.env.PATH = savedPath;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("is the very list the launcher includes, and the web crate's copy is identical", () => {
    const list = path.join(repo, "ragon-rs/node-locator/netbird-paths.json");
    expect(fs.readFileSync(path.join(repo, "ragon-web-rs/netbird-paths.json"))).toEqual(fs.readFileSync(list));
    expect(fs.readFileSync(path.join(repo, "ragon-rs/node-locator/src/lib.rs"), "utf8")).toContain('"/netbird-paths.json"');
  });
});
