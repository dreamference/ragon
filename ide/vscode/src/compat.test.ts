import { describe, expect, it } from "vitest";
import { checkCompat, compareVersions, parseVersion, PROTOCOL, type ProtocolRange } from "./compat";
import { readFileSync } from "node:fs";

const pkg = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8")) as { version: string };

const range: ProtocolRange = { own: "0.9.11", oldest: "0.9.10", firstBreaking: null };

describe("parseVersion", () => {
  it("reads the first x.y.z of the usual texts", () => {
    expect(parseVersion("ragon 0.9.11")).toEqual({ major: 0, minor: 9, patch: 11, revision: 0, pre: null });
    expect(parseVersion("ragon/0.9.11-rc1 (linux)")).toEqual({ major: 0, minor: 9, patch: 11, revision: 0, pre: "rc1" });
    expect(parseVersion("v1.2.3")).toEqual({ major: 1, minor: 2, patch: 3, revision: 0, pre: null });
  });
  it("keeps the hotfix revision in both spellings", () => {
    expect(parseVersion("ragon 0.9.10.1")).toEqual({ major: 0, minor: 9, patch: 10, revision: 1, pre: null });
    expect(parseVersion("ragon 0.9.10+1")).toEqual(parseVersion("ragon 0.9.10.1"));
    expect(parseVersion("ragon 0.9.10+1 extra")!.revision).toBe(1);
    expect(parseVersion("10.9.8+1")!.major).toBe(10);
    expect(parseVersion("x1.2.3.4.5")).not.toBeNull();
  });
  it("returns null for nothing readable", () => {
    expect(parseVersion("")).toBeNull();
    expect(parseVersion(null)).toBeNull();
    expect(parseVersion("ragon dev")).toBeNull();
  });
  it("orders numerically, not as text", () => {
    expect(compareVersions(parseVersion("0.9.10")!, parseVersion("0.9.9")!)).toBeGreaterThan(0);
  });
});

describe("hotfixes and prereleases differ from the base release", () => {
  const own = { own: "0.9.10", oldest: "0.9.10", firstBreaking: null } as ProtocolRange;
  it.each(["ragon 0.9.10.1", "ragon 0.9.10+1", "ragon 0.9.10.2", "ragon 0.9.10+2", "ragon 0.9.11-rc1"])("warns on %s", (text) => {
    const result = checkCompat(text, own);
    expect(result.level).toBe("warn");
    expect(result.message).toContain(text.replace("ragon ", "").replace("+", "."));
  });
  it("treats both hotfix spellings alike and distinct from the base and from each other's number", () => {
    const a = parseVersion("0.9.10.1")!;
    expect(compareVersions(a, parseVersion("0.9.10+1")!)).toBe(0);
    expect(compareVersions(a, parseVersion("0.9.10")!)).toBeGreaterThan(0);
    expect(compareVersions(a, parseVersion("0.9.10+2")!)).toBeLessThan(0);
  });
  it("orders a prerelease before its release", () => {
    expect(compareVersions(parseVersion("0.9.10-rc1")!, parseVersion("0.9.10")!)).toBeLessThan(0);
    expect(compareVersions(parseVersion("0.9.10-rc1")!, parseVersion("0.9.10-rc2")!)).toBeLessThan(0);
  });
  it("refuses a prerelease or older of the oldest supported release", () => {
    expect(checkCompat("ragon 0.9.10-rc1", own).level).toBe("refuse");
    expect(checkCompat("ragon 0.9.9.5", own).level).toBe("refuse");
  });
  it("a hotfix at a listed break is refused", () => {
    expect(checkCompat("ragon 0.10.0+1", { ...own, firstBreaking: "0.10.0" }).level).toBe("refuse");
    expect(checkCompat("ragon 0.10.0-rc1", { ...own, firstBreaking: "0.10.0" }).level).toBe("refuse");
  });
  it("is silent only on the exact release", () => {
    expect(checkCompat("ragon 0.9.10", own).level).toBe("ok");
  });
});

describe("checkCompat", () => {
  it("passes silently on a matching ragon", () => {
    expect(checkCompat("ragon 0.9.11", range)).toEqual({ level: "ok", message: null });
  });
  it("warns and keeps working on a newer compatible ragon", () => {
    const result = checkCompat("ragon 0.9.14", range);
    expect(result.level).toBe("warn");
    expect(result.message).toContain("0.9.14");
    expect(result.message).toContain("0.9.11");
  });
  it("warns on an older ragon that still speaks the protocol", () => {
    expect(checkCompat("ragon 0.9.10", range).level).toBe("warn");
  });
  it("refuses on a listed protocol break, with one sentence", () => {
    const result = checkCompat("ragon 0.10.0", { ...range, firstBreaking: "0.10.0" });
    expect(result.level).toBe("refuse");
    expect(result.message).toMatch(/^[^\n]+\.$/);
    expect(checkCompat("ragon 0.9.99", { ...range, firstBreaking: "0.10.0" }).level).toBe("warn");
  });
  it("refuses on a new major version even when no break is listed", () => {
    expect(checkCompat("ragon 1.0.0", range).level).toBe("refuse");
  });
  it("refuses on a ragon older than the protocol the extension speaks", () => {
    const result = checkCompat("ragon 0.9.2", range);
    expect(result.level).toBe("refuse");
    expect(result.message).toContain("0.9.10");
  });
  it("refuses when the version cannot be read", () => {
    expect(checkCompat("garbage", range).level).toBe("refuse");
    expect(checkCompat(null, range).level).toBe("refuse");
  });
});

describe("the shipped protocol range", () => {
  it("names this extension's own version and accepts it", () => {
    expect(PROTOCOL.own).toBe(pkg.version);
    expect(checkCompat(`ragon ${pkg.version}`).level).toBe("ok");
  });
});
