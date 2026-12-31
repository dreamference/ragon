// A thread exported to a file (the owner's decision 6): messages and changed files, redacted by default.
import { describe, expect, it, vi } from "vitest";

import { DEFAULT_EXPORT, exportName, redact, threadHtml, threadMarkdown, type ExportSource } from "./exportthread";

const source: ExportSource = {
  title: "Fix the flaky retry test",
  cwd: "/home/user/src/fetcher",
  home: "/home/user",
  turns: [{
    items: [
      { type: "userMessage", id: "u1", content: [{ type: "text", text: "Why does /home/user/src/fetcher/tests/test_fetch.py fail? Ask someone@example.org.", text_elements: [] }, { type: "text", text: "<project_context>\nsecret instructions\n</project_context>", text_elements: [] }] },
      { type: "reasoning", id: "r1", summary: ["Looking at the retry loop."], content: [] },
      { type: "commandExecution", id: "c1", command: "pytest -q", cwd: "/home/user/src/fetcher", processId: null, status: "completed", commandActions: [], exitCode: 1, durationMs: 10, aggregatedOutput: "FAILED with OPENAI_API_KEY=sk-proj-abcdefghijklmnop1234" },
      { type: "fileChange", id: "f1", status: "completed", changes: [{ path: "fetcher/client.py", kind: { type: "update", move_path: null }, diff: "@@ -1 +1 @@\n-a\n+b" }, { path: "NOTES.md", kind: { type: "add" }, diff: "- run the tests\n" }] },
      { type: "agentMessage", id: "m1", text: "Fixed in `/opt/tools/bin/runner` and /home/user/notes.txt." },
    ],
  } as never],
};

describe("a thread's export", () => {
  it("keeps the full command output in both formats (bug #5783)", () => {
    const command = source.turns[0].items.find((item) => item.type === "commandExecution")!;
    const aggregatedOutput = "first line\n" + "middle line\n".repeat(800) + "last line";
    const long = { ...source, turns: [{ ...source.turns[0], items: [{ ...command, aggregatedOutput }] }] };
    const options = { ...DEFAULT_EXPORT, includeCommands: true };
    expect(threadMarkdown(long, options)).toContain(aggregatedOutput);
    expect(threadHtml(long, options)).toContain(aggregatedOutput);
  });

  it("exports a diff with many separate backtick runs (bug #5783)", () => {
    const diff = "+ `x` ````y````\n" + "+ `x`\n".repeat(150_000);
    const item = { type: "fileChange", id: "diff", status: "completed", changes: [{ path: "notes.md", kind: { type: "update", move_path: null }, diff }] };
    const large = { ...source, turns: [{ items: [item] } as never] };
    expect(threadMarkdown(large, DEFAULT_EXPORT)).toContain("`````diff\n" + diff + "\n`````");
    expect(threadHtml(large, DEFAULT_EXPORT)).toContain('<code class="language-diff">');
  });

  it("holds a changed file whose entry names no operation and no diff (tracker #3967)", () => {
    const items = [{ type: "fileChange", id: "f1", status: "completed", changes: [{ path: "odd.py" }, { path: "NOTES.md", kind: { type: "add" }, diff: "one\n" }] }];
    const text = threadMarkdown({ ...source, turns: [{ items } as never] }, DEFAULT_EXPORT);
    expect(text).toContain("**Changed `odd.py`**");
    expect(text).toContain("**Added `NOTES.md`**");
  });

  it("holds the messages and the changed files, redacted, without commands, thinking or the project context by default", () => {
    const text = threadMarkdown(source, DEFAULT_EXPORT);
    expect(text).toContain("# Fix the flaky retry test");
    expect(text).toContain("Why does ./tests/test_fetch.py fail? Ask [email].");
    expect(text).toContain("**Changed `fetcher/client.py`**");
    expect(text).toContain("```diff\n@@ -1 +1 @@\n-a\n+b\n```");
    expect(text).toContain("**Added `NOTES.md`**\n\n```diff\n+- run the tests\n```");
    expect(text).toContain("Fixed in `…/runner` and ~/notes.txt.");
    for (const absent of ["/home/user", "someone@example.org", "secret instructions", "pytest -q", "Looking at the retry loop"]) expect(text).not.toContain(absent);
  });

  it("adds commands and thinking when asked, still masking tokens, and keeps everything when nothing is redacted", () => {
    const text = threadMarkdown(source, { ...DEFAULT_EXPORT, includeCommands: true, includeReasoning: true });
    expect(text).toContain("**Ran** `pytest -q` (exit 1)");
    expect(text).toContain("OPENAI_API_KEY=[masked]");
    expect(text).toContain("> **Thinking:** Looking at the retry loop.");
    const plain = threadMarkdown(source, { ...DEFAULT_EXPORT, redactPaths: false, redactEmails: false, redactTokens: false, includeCommands: true });
    expect(plain).toContain("/home/user/src/fetcher/tests/test_fetch.py");
    expect(plain).toContain("someone@example.org");
    expect(plain).toContain("sk-proj-abcdefghijklmnop1234");
  });

  it("is a self-contained web page with no script, and a safe file name", () => {
    const html = threadHtml(source, { ...DEFAULT_EXPORT, format: "html" });
    expect(html).toContain("<title>Fix the flaky retry test</title>");
    expect(html).toContain("default-src 'none'");
    expect(html).not.toMatch(/<script/i);
    expect(exportName("Fix: the flaky / retry test?", "markdown")).toBe("Fix-the-flaky-retry-test.md");
    expect(exportName("", "html")).toBe("thread.html");
    expect(redact("C:\\Users\\user\\proj\\a.txt", DEFAULT_EXPORT, { cwd: "/x", home: null })).toBe("…/a.txt");
  });
});

describe("a redacted export's edges", () => {
  it("redacts the HTML page's title as the body, and leaves a sibling folder that shares the name's start", () => {
    const titled = { ...source, title: "Fix /home/user/src/fetcher/retry.py" };
    expect(threadHtml(titled, DEFAULT_EXPORT)).not.toContain("/home/user/src");
    expect(redact("/home/user/src/fetcher-old/x and /home/user/src/fetcher/run.py", DEFAULT_EXPORT, { cwd: "/home/user/src/fetcher", home: null }))
      .toBe("…/x and ./run.py");
  });
});

describe("an export's date", () => {
  it("is the day where the user is, not the UTC one", () => {
    vi.stubEnv("TZ", "America/New_York");
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2015-03-01T04:30:00Z"));
    try {
      expect(threadMarkdown(source, DEFAULT_EXPORT)).toContain("Exported from Ragon on 2015-02-28.");
    } finally {
      vi.useRealTimers();
      vi.unstubAllEnvs();
    }
  });
});

describe("an answer stopped inside a code block (bug #6558)", () => {
  const user = (id: string, text: string) => ({ type: "userMessage", id, content: [{ type: "text", text, text_elements: [] }] });
  const chat = (answer: string): ExportSource => ({
    ...source,
    turns: [{ items: [{ type: "agentMessage", id: "m1", text: answer }, user("u2", "Next question")] } as never],
  });

  it("an unfinished fence ends with its message (bug #6558)", () => {
    for (const [answer, closing] of [["```sh\necho a", "```"], ["Run:\n\n~~~~\necho a\n~~~\n", "~~~~"]]) {
      expect(threadMarkdown(chat(answer), DEFAULT_EXPORT)).toContain(`\n${closing}\n\n### You\n\nNext question`);
      expect(threadHtml(chat(answer), DEFAULT_EXPORT)).toContain(`<p dir="auto">Next question</p>`);
    }
    // A closed block, and one a list holds (the next heading ends the list), stay as they are.
    for (const answer of ["```sh\necho a\n```", "- step\n\n  ```sh\n  echo a"]) {
      expect(threadMarkdown(chat(answer), DEFAULT_EXPORT)).toContain(`${answer}\n\n### You`);
      expect(threadHtml(chat(answer), DEFAULT_EXPORT)).toContain(`<p dir="auto">Next question</p>`);
    }
  });
});

describe("an exported page's writing direction", () => {
  it("right-to-left paragraphs carry their direction (bugs #6574 #6575)", () => {
    const text = "# مرحبا\n\nجملة عربية!\n\n- بند\n\n| عمود |\n| --- |\n| خلية |\n\n```\nls -l\n```\n\nشغل `npm test` الآن";
    const chat = { ...source, turns: [{ items: [{ type: "agentMessage", id: "m", text }] } as never] };
    const html = threadHtml(chat, DEFAULT_EXPORT);
    for (const tag of ["h1", "p", "li", "th", "td"]) expect(html).toMatch(new RegExp(`<${tag} dir="auto">`));
    expect(html).not.toMatch(/<(p|li|th|td|h[1-6])>/);
    expect(html).toContain('<pre dir="ltr">');
    expect(html).toContain('<code dir="ltr">npm test</code>');
  });

  it("isolates a missing picture notice from the surrounding RTL paragraph", () => {
    const text = "![صورة](/images/0123456789abcdef.jpg) مرحبا بالعالم!";
    const chat = { ...source, turns: [{ items: [{ type: "agentMessage", id: "m", text }] } as never] };
    expect(threadHtml(chat, DEFAULT_EXPORT)).toContain(
      '<p dir="auto"><bdi>[Picture not included: صورة]</bdi> مرحبا بالعالم!</p>',
    );
  });
});
