import { describe, expect, it } from "vitest";

import { fileChipTarget, renderMarkdown } from "./markdown";

describe("file names in an answer", () => {
  it("names the file and the line of a code span that looks like one", () => {
    expect(fileChipTarget("notes/missing.txt")).toEqual({ path: "notes/missing.txt", line: null });
    expect(fileChipTarget("src/app.py:12")).toEqual({ path: "src/app.py", line: 12 });
    expect(fileChipTarget("stats.py")).toEqual({ path: "stats.py", line: null });
  });

  it("leaves other code alone", () => {
    for (const text of ["npm test", "1.5", "www.example.com", "a b.py", "x = y.z()", "foo"]) expect(fileChipTarget(text)).toBeNull();
  });

  it("renders a chip that carries the path, and escapes it", () => {
    expect(renderMarkdown("see `notes.txt` and `ls -l`")).toContain('class="file-chip" role="link" tabindex="0" data-file="notes.txt"');
    expect(renderMarkdown("`ls -l`")).toContain("<code>ls -l</code>");
    expect(renderMarkdown("`a<b>.py`")).not.toContain("<b>");
  });
});
