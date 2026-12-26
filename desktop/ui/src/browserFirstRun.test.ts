import { describe, expect, it } from "vitest";
import { firstRunToShow, parseFirstRun, withSeen } from "./browserFirstRun";

const note = (key: string, lines: unknown = ["Ragon found Google Chrome. Open chrome://inspect/#remote-debugging."]) =>
  ({ key, title: "Browser use: Ragon can work in Google Chrome", lines });

describe("the first-run note of browser use (BU28)", () => {
  it("is read from what the app hands over", () => {
    const parsed = parseFirstRun(note("chrome-linux"));
    expect(parsed?.key).toBe("chrome-linux");
    expect(parsed?.lines[0]).toContain("chrome://inspect/#remote-debugging");
  });

  it("refuses anything that is not the launcher's shape", () => {
    expect(parseFirstRun(null)).toBeNull();
    expect(parseFirstRun(undefined)).toBeNull();
    expect(parseFirstRun("not a message")).toBeNull();
    expect(parseFirstRun(note("../x"))).toBeNull();
    expect(parseFirstRun(note("chrome-linux", []))).toBeNull();
    expect(parseFirstRun(note("chrome-linux", "text"))).toBeNull();
    expect(parseFirstRun({ key: "a", title: 3, lines: ["x"] })).toBeNull();
  });

  it("bounds what it shows", () => {
    const many = Array.from({ length: 20 }, (_, index) => `line ${index} ${"x".repeat(900)}`);
    const parsed = parseFirstRun(note("clean-linux", many));
    expect(parsed?.lines).toHaveLength(8);
    expect(parsed?.lines[0].length).toBe(600);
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
