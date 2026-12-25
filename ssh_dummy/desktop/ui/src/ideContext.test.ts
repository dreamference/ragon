import { describe, expect, it } from "vitest";
import { chipSummary, foldIdeContext } from "./ideContext";

const block = (body: string, request: string) => `# Context from my IDE setup:\n${body}\n## My request for Codex:\n${request}`;

describe("N2: the editor's context block folds into a chip", () => {
  it("a plain message is left alone", () => {
    expect(foldIdeContext("hello")).toBeNull();
    expect(foldIdeContext("Staging\n## My request for Codex:\nliteral")).toBeNull();
  });

  it("the file, the selected lines and the tabs", () => {
    const text = block("\n## Active file: src/lib.rs\n\n## Active selection of the file:\nfn a() {}\nfn b() {}\n## Open tabs:\n- lib.rs: src/lib.rs\n- main.rs: src/main.rs\n", "explain");
    const folded = foldIdeContext(text)!;
    expect(folded.request).toBe("explain");
    expect(folded.chip).toEqual({ activeFile: "src/lib.rs", selectionLines: 2, selectionRanges: 1, openTabs: 2, diagnostics: 0 });
    expect(chipSummary(folded.chip)).toBe("src/lib.rs · 2 selected lines · 2 open tabs");
    expect(new TextDecoder().decode(new TextEncoder().encode(text).slice(folded.requestOffset))).toBe("explain");
  });

  it("ranges only, several of them", () => {
    const folded = foldIdeContext(block("\n## Active file: a.ts\n\n## Active selection ranges:\n- a.ts: line 1, column 1 to line 1, column 4\n- a.ts: line 9, column 1 to line 10, column 1\n", "go"))!;
    expect(folded.chip).toMatchObject({ activeFile: "a.ts", selectionLines: 0, selectionRanges: 2 });
  });

  it("tabs omitted and diagnostics count, and a selected line that looks like a heading stays text", () => {
    const body = "\n## Active file: a\n\n## Active selection of the file:\n## Open tabs:\n- fake\n## Open tabs:\n- t: p\n[3 open tabs omitted.]\n\n## Diagnostics:\n- a:1:1 error: x\n[2 diagnostics omitted.]\n";
    const folded = foldIdeContext(block(body, "r"))!;
    expect(folded.chip.openTabs).toBe(4);
    expect(folded.chip.diagnostics).toBe(3);
    expect(chipSummary(folded.chip)).toContain("3 problems");
  });

  it("the request is what follows the last delimiter, trimmed, and its offset counts bytes", () => {
    const text = "# Context from my IDE setup:\n\n## Open tabs:\n- é: é\n\n## My request for Codex:\n  Do it\n## My request for Codex:\n  é after \n";
    const folded = foldIdeContext(text)!;
    expect(folded.request).toBe("é after");
    const bytes = new TextEncoder().encode(text);
    expect(new TextDecoder().decode(bytes.slice(folded.requestOffset, folded.requestOffset + 8))).toBe("é after");
  });

  it("a truncated selection counts its lines, not the note", () => {
    const body = "\n## Active file: a\n\n## Active selection of the file:\nl1\nl2\n[Selection truncated to 40000 characters.]\n";
    expect(foldIdeContext(block(body, "r"))!.chip.selectionLines).toBe(2);
  });

  it("an empty request and an empty cursor still fold", () => {
    expect(foldIdeContext(block("\n## Active file: a\n", ""))!.request).toBe("");
  });
});
