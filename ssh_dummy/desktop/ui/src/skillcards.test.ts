import { describe, expect, it } from "vitest";

import { badgeLetter, friendlyName, oneLine, splitSkills } from "./skillcards";

describe("the Customize page's card words", () => {
  it("title-cases an identifier", () => {
    expect(friendlyName("pdf-search")).toBe("Pdf Search");
    expect(friendlyName("$jupyter_notebook")).toBe("Jupyter Notebook");
    expect(friendlyName("")).toBe("");
  });
  it("cuts a description to one line", () => {
    expect(oneLine("Short.")).toBe("Short.");
    expect(oneLine("First line.\nSecond line.")).toBe("First line.");
    const long = oneLine("word ".repeat(60), 40);
    expect(long.length).toBeLessThanOrEqual(41);
    expect(long.endsWith("…")).toBe(true);
  });
  it("draws a badge from the first letter", () => {
    expect(badgeLetter("lint")).toBe("L");
    expect(badgeLetter("  ½x")).toBe("½");
    expect(badgeLetter("--")).toBe("•");
  });
  it("splits the system's skills from the rest", () => {
    const { installed, system } = splitSkills([{ scope: "user" }, { scope: "system" }, { scope: "repo" }]);
    expect(installed.map((entry) => entry.scope)).toEqual(["user", "repo"]);
    expect(system).toHaveLength(1);
  });
});
