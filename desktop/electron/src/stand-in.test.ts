import { describe, expect, it } from "vitest";
import { folderName } from "../e2e/stand-in";

describe("folderName", () => {
  it("reads the last part of a path, with either separator", () => {
    expect(folderName("/tmp/work/site")).toBe("site");
    expect(folderName("C:\\Temp\\work\\site")).toBe("site");
    expect(folderName("C:\\Temp\\work/site\\")).toBe("site");
  });
});
