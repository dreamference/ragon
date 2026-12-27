import { describe, expect, it } from "vitest";
import { advisorLine, isAdvisorHook } from "./advisor";
import { desktopMessages } from "./i18n/desktopMessages";
import { parseSlash, matchCommands } from "./composer";

describe("the session's Advisor line", () => {
  it("shows off, on and waiting", () => {
    expect(advisorLine({ state: "off", node: null, level: "auto" }, false)).toEqual({ state: "off", text: "off (no advisor node)" });
    expect(advisorLine({ state: "off", node: "box-b", level: "off" }, false).text).toBe("off (advisor.level is off)");
    expect(advisorLine({ state: "on", node: "box-b", level: "auto" }, false)).toEqual({ state: "on", text: "on (box-b, auto)" });
    expect(advisorLine({ state: "on", node: "box-b", level: "verdict" }, false).text).toBe("on (box-b, verdict only)");
    expect(advisorLine({ state: "on", node: "box-b", level: "auto" }, true)).toEqual({ state: "waiting", text: "waiting for box-b" });
    expect(advisorLine(null, true).state).toBe("waiting");
  });
  // Bug #4742: a node is found, but this machine's sessions do not ask it.
  it("says that the node is not set up here, in every language", () => {
    const found = { state: "off", node: "box-b", level: "auto" } as const;
    expect(advisorLine(found, false)).toEqual({ state: "off", text: "off (box-b is not set up here)" });
    for (const texts of Object.values(desktopMessages)) {
      const line = advisorLine(found, false, (key) => texts[key]);
      expect(line.text).toContain("box-b");
    }
  });
  it("says unknown when the launcher did not answer", () => {
    expect(advisorLine(null, false).state).toBe("unknown");
    expect(advisorLine({ state: "unknown", node: null, level: null }, false).state).toBe("unknown");
  });
  it("takes the launcher's hook message as a consult in flight", () => {
    expect(isAdvisorHook("Advisor on box-b is reviewing (up to 9 min)")).toBe(true);
    expect(isAdvisorHook("snapshot")).toBe(false);
    expect(isAdvisorHook(null)).toBe(false);
  });
});

describe("/advisor", () => {
  it("is a command that takes the question", () => {
    expect(parseSlash("/advisor why is the build red?")).toMatchObject({ command: { name: "advisor" }, args: "why is the build red?" });
    expect(matchCommands("advis", { view: "work", hasThread: false }).map((c) => c.name)).toEqual(["advisor"]);
  });
});
