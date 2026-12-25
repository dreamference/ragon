import { describe, expect, it } from "vitest";
import { decodeFirstRun, firstRunPath, firstRunToShow, parseBrowserComposer, parseFirstRun, withSeen } from "./browserFirstRun";

const note = (key: string, lines: unknown = ["Ragon found Google Chrome. Open chrome://inspect/#remote-debugging."]) =>
  JSON.stringify({ key, title: "Browser use: Ragon can work in Google Chrome", lines });

describe("the first-run note of browser use (BU28)", () => {
  it("is read from the agent's folder and parsed", () => {
    expect(firstRunPath("/home/a/.ragon/")).toBe("/home/a/.ragon/browser/first-run.json");
    const parsed = parseFirstRun(note("chrome-linux"));
    expect(parsed?.key).toBe("chrome-linux");
    expect(parsed?.lines[0]).toContain("chrome://inspect/#remote-debugging");
  });

  it("refuses anything that is not the launcher's shape", () => {
    expect(parseFirstRun(null)).toBeNull();
    expect(parseFirstRun("not json")).toBeNull();
    expect(parseFirstRun(note("../x"))).toBeNull();
    expect(parseFirstRun(note("chrome-linux", []))).toBeNull();
    expect(parseFirstRun(note("chrome-linux", "text"))).toBeNull();
    expect(parseFirstRun(JSON.stringify({ key: "a", title: 3, lines: ["x"] }))).toBeNull();
  });

  it("bounds what it shows", () => {
    const many = Array.from({ length: 20 }, (_, index) => `line ${index} ${"x".repeat(900)}`);
    const parsed = parseFirstRun(note("clean-linux", many));
    expect(parsed?.lines).toHaveLength(8);
    expect(parsed?.lines[0].length).toBe(600);
  });

  it("decodes the base64 answer of fs/readFile, UTF-8 included", () => {
    const text = note("clean-macos", ["Ragon uses a clean browser — Safari cannot be attached."]);
    const base64 = btoa(String.fromCharCode(...new TextEncoder().encode(text)));
    expect(parseFirstRun(decodeFirstRun(base64))?.lines[0]).toContain("—");
    expect(decodeFirstRun("%%%")).toBeNull();
    expect(decodeFirstRun(null)).toBeNull();
  });

  it("shows once per browser and system", () => {
    const chrome = parseFirstRun(note("chrome-linux"));
    expect(firstRunToShow(chrome, [])?.key).toBe("chrome-linux");
    expect(firstRunToShow(chrome, ["chrome-linux"])).toBeNull();
    expect(firstRunToShow(chrome, ["brave-linux", "chrome-macos"])?.key).toBe("chrome-linux");
    expect(firstRunToShow(null, [])).toBeNull();
    expect(withSeen(["a", "b"], "a")).toEqual(["b", "a"]);
    expect(withSeen(Array.from({ length: 25 }, (_, index) => `k${index}`), "z")).toHaveLength(20);
  });
});


it("hides the composer until the launcher publishes a valid enabled status", () => {
  expect(parseBrowserComposer(null)).toBeNull();
  expect(parseBrowserComposer("broken")).toBeNull();
  expect(parseBrowserComposer('{"switchable":"true"}')).toBeNull();
  expect(parseBrowserComposer('{"switchable":false,"pid":42}')).toBe(false);
  expect(parseBrowserComposer('{"switchable":true,"pid":42}')).toBe(true);
});
