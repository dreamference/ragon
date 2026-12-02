import { describe, expect, it } from "vitest";

import { NIGHT_TEMPLATES, templateById } from "./nighttemplates";

describe("the Scheduled page's templates (owner ruling Q3)", () => {
  it("offers between three and six, each with a distinct id (icons are typed as IconName)", () => {
    expect(NIGHT_TEMPLATES.length).toBeGreaterThanOrEqual(3);
    expect(NIGHT_TEMPLATES.length).toBeLessThanOrEqual(6);
    expect(new Set(NIGHT_TEMPLATES.map((entry) => entry.id)).size).toBe(NIGHT_TEMPLATES.length);
    for (const entry of NIGHT_TEMPLATES) {
      expect(entry.task.length).toBeGreaterThan(40);
      expect(entry.title.length).toBeLessThan(40);
    }
  });
  it("finds one by id", () => {
    expect(templateById("fix-tests")?.title).toBe("Fix the failing tests");
    expect(templateById("nope")).toBeNull();
  });
});
