// The review pane's diff reader (DESKTOP_PARITY §2.5): files, hunks and line numbers; one hunk as a
// patch; the split view's rows; the comments sent to the composer.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { changeDiff, commentsMessage, editPatch, editable, zeroContext, filePatch, fingerprint, hunkNewText, hunkPatch, parseDiff, revertQuestion, splitRows, underDirectory, wellFormed } from "./diff";

const GIT = `diff --git a/a.txt b/a.txt
index 1111111..2222222 100644
--- a/a.txt
+++ b/a.txt
@@ -1,3 +1,3 @@
 line 1
-line 2
+line 2 changed
 line 3
@@ -34,3 +34,4 @@
 line 34
 line 35
+line 35b
 line 36
diff --git a/new.txt b/new.txt
new file mode 100644
index 0000000..ce01362
--- /dev/null
+++ b/new.txt
@@ -0,0 +1 @@
+hello
\\ No newline at end of file
`;

describe("the diff reader", () => {
  it.each([
    `index 1111111..2222222 160000
--- a/lib
+++ b/lib
@@ -1 +1 @@
-Subproject commit 1111111
+Subproject commit 2222222`,
    `new file mode 100644
--- /dev/null
+++ b/lib
@@ -0,0 +1 @@
+(not shown: not a regular file)`,
  ])("shows repository placeholders without an editable hunk (#5927)", (diff) => {
    const [file] = parseDiff(`diff --git a/lib b/lib\n${diff}\n`);
    expect(file.hunks).toHaveLength(1);
    expect(editable(file, 0)).toBe(false);
  });

  it("reads git's diff: files, their status, hunks and both line numbers", () => {
    const files = parseDiff(GIT);
    expect(files.map((file) => [file.path, file.status, file.added, file.removed, file.hunks.length])).toEqual([
      ["a.txt", "modified", 2, 1, 2],
      ["new.txt", "added", 1, 0, 1],
    ]);
    const [first] = files[0].hunks;
    expect(first.lines.map((line) => [line.kind, line.oldNo, line.newNo])).toEqual([
      ["context", 1, 1], ["del", 2, null], ["add", null, 2], ["context", 3, 3],
    ]);
    expect(files[0].hunks[1].lines[2]).toEqual({ kind: "add", text: "line 35b", oldNo: null, newNo: 36 });
    expect(files[1].hunks[0].lines.map((line) => line.kind)).toEqual(["add", "note"]);
  });

  it("reads a diff without `diff --git` lines, and a removed line that looks like a header", () => {
    const plain = `--- a/x.py\n+++ b/x.py\n@@ -1,2 +1,2 @@\n--- not a header\n+++ not one either\n same\n--- a/y.py\n+++ b/y.py\n@@ -1 +1 @@\n-a\n+b\n`;
    const files = parseDiff(plain);
    expect(files.map((file) => file.path)).toEqual(["x.py", "y.py"]);
    expect(files[0].hunks[0].lines.map((line) => `${line.kind}:${line.text}`)).toEqual(["del:-- not a header", "add:++ not one either", "context:same"]);
  });

  it("makes a patch of one hunk with the file's header, for git apply", () => {
    const [file] = parseDiff(GIT);
    expect(hunkPatch(file, 1)).toBe(`diff --git a/a.txt b/a.txt
index 1111111..2222222 100644
--- a/a.txt
+++ b/a.txt
@@ -34,3 +34,4 @@
 line 34
 line 35
+line 35b
 line 36
`);
    expect(filePatch(parseDiff(GIT)[1])).toContain("new file mode 100644\n");
    expect(filePatch(parseDiff(GIT)[1])).toContain("+hello\n\\ No newline at end of file\n");
  });

  it("pairs removals with their replacements in the split view", () => {
    const [file] = parseDiff(GIT);
    expect(splitRows(file.hunks[0]).map((row) => [row.left?.text ?? null, row.right?.text ?? null])).toEqual([
      ["line 1", "line 1"], ["line 2", "line 2 changed"], ["line 3", "line 3"],
    ]);
  });

  it("marks a file viewed until its changes change, and sends comments to the composer", () => {
    const [file] = parseDiff(GIT);
    expect(fingerprint(file)).toBe(fingerprint(parseDiff(GIT)[0]));
    expect(fingerprint(file)).not.toBe(fingerprint(parseDiff(GIT.replace("line 35b", "line 35c"))[0]));
    expect(commentsMessage([
      { path: "a.txt", line: 2, side: "new", quote: "line 2 changed", text: "Say why it changed." },
      { path: "a.txt", line: 2, side: "old", quote: "line 2", text: "Keep this one." },
    ])).toBe("Please address these review comments:\n- a.txt:2 `line 2 changed`: Say why it changed.\n- a.txt:2 (removed line) `line 2`: Keep this one.");
    expect(commentsMessage([])).toBe("");
  });
});

describe("a turn's diff under a folder of the repository", () => {
  it("moves every path under the folder, and nothing else", () => {
    const diff = "diff --git a/greet.py b/greet.py\n--- a/greet.py\n+++ b/greet.py\n@@ -1 +1 @@\n-print('Hello ')\n+print('Hi, ')\n";
    expect(underDirectory(diff, "app")).toBe("diff --git a/app/greet.py b/app/greet.py\n--- a/app/greet.py\n+++ b/app/greet.py\n@@ -1 +1 @@\n-print('Hello ')\n+print('Hi, ')\n");
    expect(underDirectory(diff, "src\\app\\")).toContain("+++ b/src/app/greet.py");
    expect(underDirectory(diff, "")).toBe(diff);
    // A new file keeps /dev/null.
    expect(underDirectory("--- /dev/null\n+++ b/new.txt\n", "app")).toBe("--- /dev/null\n+++ b/app/new.txt\n");
  });

  it("leaves a changed line that reads like a file header as it is", () => {
    const diff = "diff --git a/notes.md b/notes.md\n--- a/notes.md\n+++ b/notes.md\n@@ -1 +1 @@\n--- a/old\n+++ b/new\n";
    expect(underDirectory(diff, "docs")).toBe("diff --git a/docs/notes.md b/docs/notes.md\n--- a/docs/notes.md\n+++ b/docs/notes.md\n@@ -1 +1 @@\n--- a/old\n+++ b/new\n");
  });
});

describe("Revert's question", () => {
  const edit = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\n";
  const said = (text: string) => ({ type: "agentMessage", text });
  const ran = { type: "commandExecution" };

  it("says the files are undone and nothing of shell commands when none ran", () => {
    const question = revertQuestion([{ diff: edit, items: [said("done")] }], 0);
    expect(question).toBe("Remove this turn from the chat and undo the file changes it made? The conversation cannot be brought back from here.");
  });

  it("says what shell commands changed is not undone when the turn ran one", () => {
    const question = revertQuestion([{ diff: edit, items: [ran, said("done")] }], 0);
    expect(question).toBe("Remove this turn from the chat and undo the file changes it made? Changes made by shell commands in this turn are not undone. The conversation cannot be brought back from here.");
    // With no diff too: the files the commands wrote stay as they are.
    expect(revertQuestion([{ diff: null, items: [ran] }], 0)).toContain("Changes made by shell commands in this turn are not undone.");
  });

  it("says the edits stay on disk when the turn changed files but has no diff", () => {
    const changed = { type: "fileChange", status: "completed" };
    expect(revertQuestion([{ diff: null, items: [changed] }], 0)).toBe(
      "Remove this turn from the chat; it changed files, but they cannot be undone here, so the edits stay on disk? The conversation cannot be brought back from here.",
    );
    // A change that was declined or failed wrote nothing the question could speak of.
    expect(revertQuestion([{ diff: null, items: [{ type: "fileChange", status: "declined" }] }], 0)).toContain("it made no file changes this window knows of");
  });

  it("says of an empty diff only what is true of edits that cancelled out and of edits that were not recorded", () => {
    // The engine sends "" for both: after a net change of nothing, and when it lost track of an earlier diff.
    const changed = { type: "fileChange", status: "completed" };
    expect(revertQuestion([{ diff: "", items: [changed] }], 0)).toBe(
      "Remove this turn from the chat; it edited files, but no change is recorded that could be undone here (the edits cancelled out, or they were not recorded), so files stay as they are? The conversation cannot be brought back from here.",
    );
  });

  it("says the file changes of the later turns it removes are not undone", () => {
    const changed = { type: "fileChange", status: "completed" };
    const none = { diff: null, items: [said("a")] };
    const stays = "File changes made by the turn after it are not undone.";
    expect(revertQuestion([none, { diff: edit, items: [changed] }], 0)).toContain(stays);
    expect(revertQuestion([none, { diff: null, items: [changed] }], 0)).toContain(stays);
    expect(revertQuestion([none, { diff: edit, items: [] }], 0)).toContain(stays);
    expect(revertQuestion([{ diff: edit, items: [changed] }, none, { diff: edit, items: [changed] }], 0)).toContain("File changes made by the 2 turns after it are not undone.");
    // Nothing to say of a later turn that changed nothing, nor of an earlier one, which stays.
    expect(revertQuestion([{ diff: edit, items: [changed] }, none, { diff: null, items: [{ type: "fileChange", status: "declined" }] }], 0)).not.toContain("File changes made by");
    expect(revertQuestion([{ diff: edit, items: [changed] }, none], 1)).not.toContain("File changes made by");
  });

  it("counts the later turns it removes, and their shell commands", () => {
    const turns = [{ diff: edit, items: [said("a")] }, { diff: null, items: [said("b")] }, { diff: null, items: [ran] }];
    const question = revertQuestion(turns, 0);
    expect(question).toMatch(/^Remove this turn and the 2 after it from the chat and undo the file changes it made\?/);
    expect(question).toContain("Changes made by shell commands in these turns are not undone.");
    // The last turn alone: the earlier turns' commands are not its concern.
    expect(revertQuestion([{ diff: null, items: [ran] }, { diff: edit, items: [said("c")] }], 1)).not.toContain("shell");
  });
});

describe("an edit in the review pane (item 16)", () => {
  const diff = [
    "diff --git a/app.py b/app.py",
    "index 1111111..2222222 100644",
    "--- a/app.py",
    "+++ b/app.py",
    "@@ -3,3 +3,4 @@ def main():",
    "     a = 1",
    "-    b = 2",
    "+    b = 3",
    "+    c = 4",
    "     return a",
  ].join("\n");

  it("starts from the hunk's lines as the file has them now, and changes only those", () => {
    const [file] = parseDiff(diff);
    expect(editable(file, 0)).toBe(true);
    expect(hunkNewText(file.hunks[0])).toBe("    a = 1\n    b = 3\n    c = 4\n    return a");
    const patch = editPatch(file, 0, "    a = 1\n    b = 30\n    c = 4\n    return a\n");
    expect(patch).toBe([
      "diff --git a/app.py b/app.py", "--- a/app.py", "+++ b/app.py", "@@ -3,4 +3,4 @@",
      "     a = 1", "-    b = 3", "+    b = 30", "     c = 4", "     return a",
    ].join("\n") + "\n");
    // Context at both ends: git takes it as it is.
    expect(zeroContext(patch!)).toBe(false);
    // The hunk's first line changed: no context before it, so --unidiff-zero.
    expect(zeroContext(editPatch(file, 0, "    a = 10\n    b = 3\n    c = 4\n    return a")!)).toBe(true);
    // Nothing changed: no patch.
    expect(editPatch(file, 0, hunkNewText(file.hunks[0]))).toBeNull();
    // Everything taken out.
    expect(editPatch(file, 0, "")?.split("\n")[3]).toBe("@@ -3,4 +2,0 @@");
  });

  it("writes into a hunk that only took lines out where they were, not a line higher", () => {
    // git puts a range of no lines at the line before it: the insertion goes after that line.
    const [emptied] = parseDiff(["diff --git a/x b/x", "--- a/x", "+++ b/x", "@@ -1,2 +0,0 @@", "-a", "-b"].join("\n"));
    expect(editable(emptied, 0)).toBe(true);
    expect(editPatch(emptied, 0, "c")?.split("\n")[3]).toBe("@@ -0,0 +1,1 @@");
    const [cut] = parseDiff(["diff --git a/x b/x", "--- a/x", "+++ b/x", "@@ -5,2 +4,0 @@", "-a", "-b"].join("\n"));
    expect(editPatch(cut, 0, "c")?.split("\n")[3]).toBe("@@ -4,0 +5,1 @@");
  });

  it("is not offered for a deleted file, a binary one, or a hunk that ends without a newline", () => {
    const [deleted] = parseDiff(["diff --git a/x b/x", "deleted file mode 100644", "--- a/x", "+++ /dev/null", "@@ -1 +0,0 @@", "-gone"].join("\n"));
    expect(editable(deleted, 0)).toBe(false);
    const [noNewline] = parseDiff(["diff --git a/y b/y", "--- a/y", "+++ b/y", "@@ -1 +1 @@", "-old", "+new", "\\ No newline at end of file"].join("\n"));
    expect(editable(noNewline, 0)).toBe(false);
    expect(editPatch(noNewline, 0, "newer")).toBeNull();
  });
});

describe("changeDiff", () => {
  const text = "# Commands\n- Test: pytest\n\n---\n";

  it("shows every line of an added file as added and of a deleted one as deleted, a list's dash included", () => {
    expect(changeDiff({ kind: { type: "add" }, diff: text })).toBe("+# Commands\n+- Test: pytest\n+\n+---");
    expect(changeDiff({ kind: { type: "delete" }, diff: text })).toBe("-# Commands\n-- Test: pytest\n-\n----");
  });

  it("leaves an edited file's unified diff and an empty file as they are", () => {
    const edit = "@@ -1 +1 @@\n-a\n+b\n";
    expect(changeDiff({ kind: { type: "update" }, diff: edit })).toBe(edit);
    expect(changeDiff({ kind: { type: "add" }, diff: "" })).toBe("");
  });
});

describe("legacy bytes and CRLF files (#4770)", () => {
  const crlf = parseDiff("--- a/c.txt\n+++ b/c.txt\n@@ -1,3 +1,3 @@\n one\r\n-two\r\n+deux\r\n three\r\n")[0];

  it("keeps CRLF line endings when a hunk is edited", () => {
    expect(editable(crlf, 0)).toBe(true);
    const shown = hunkNewText(crlf.hunks[0]);
    expect(shown).toBe("one\ndeux\nthree");
    expect(editPatch(crlf, 0, shown)).toBeNull();
    expect(editPatch(crlf, 0, "one\nzwei\nthree")).toContain("\n one\r\n-deux\r\n+zwei\r\n three\r\n");
  });

  it("editPatch keeps CRLF when refilling an emptied file (bug #5421)", () => {
    const [emptied] = parseDiff("diff --git a/c.txt b/c.txt\n--- a/c.txt\n+++ b/c.txt\n@@ -1,2 +0,0 @@\n-one\r\n-two\r\n");
    const patch = editPatch(emptied, 0, "uno\ndos");
    expect(patch).toContain("\n+uno\r\n+dos\r\n");
  });

  it("does not edit a hunk that mixes line endings", () => {
    const mixed = parseDiff("--- a/m.txt\n+++ b/m.txt\n@@ -1 +1,2 @@\n one\r\n+two\n")[0];
    expect(editable(mixed, 0)).toBe(false);
  });

  it("sends no unpaired surrogate to the model", () => {
    const message = commentsMessage([{ path: "a.txt", line: 1, side: "new", quote: "caf\udce9", text: "fix" }]);
    expect(message).toContain("caf\ufffd");
    expect(message).not.toContain("\udce9");
    expect(wellFormed("\ud83d\ude00 \udce9")).toBe("\ud83d\ude00 \ufffd");
  });
});

it("quoted_git_names_round_trip_through_review_and_hunk_edit (bug #5629)", () => {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), "review-path-"));
  const file = "caf\u00e9 notes.txt";
  const git = (...args: string[]) => execFileSync(
    "git", ["-c", "core.quotePath=true", "-c", "core.autocrlf=false", ...args], { cwd, encoding: "utf8" },
  );
  try {
    git("init", "-q");
    fs.writeFileSync(path.join(cwd, file), "first\nold\nlast\n");
    git("add", "--", file);
    fs.writeFileSync(path.join(cwd, file), "first\nchanged\nlast\n");
    const [review] = parseDiff(git("diff", "--no-ext-diff", "--no-color", "--", file));
    expect(review.path).toBe(file);
    const patch = editPatch(review, 0, "first\nedited\nlast");
    expect(patch).not.toBeNull();
    execFileSync("git", ["-c", "core.autocrlf=false", "apply", "--recount"], { cwd, input: patch! });
    expect(fs.readFileSync(path.join(cwd, file), "utf8")).toBe("first\nedited\nlast\n");
    const [renamed] = parseDiff(String.raw`diff --git "a/a\\b" "b/a\"b"
rename from "a\\b"
rename to "a\"b"
`);
    expect(renamed.oldPath).toBe("a\\b");
    expect(renamed.path).toBe('a"b');
  } finally {
    fs.rmSync(cwd, { recursive: true, force: true });
  }
});

describe("saving an edited hunk whose last line is blank", () => {
  // Bug #6320: editPatch took the textarea's last separator for a stray newline, and the blank line with it.
  const run = (cwd: string, args: string[], input?: string) => execFileSync("git", ["-c", "core.autocrlf=false", ...args], {
    cwd, input, encoding: "utf8", env: { ...process.env, GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null" },
  });

  it("initializes the hunk fixture when Git cannot read the OS null path (bug #6977)", () => {
    const repo = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-hunk-config-"));
    const devNull = Object.getOwnPropertyDescriptor(os, "devNull")!;
    try {
      // Supply an unusable config in place of the Windows device name, including on POSIX.
      const badConfig = path.join(repo, "invalid-gitconfig");
      fs.writeFileSync(badConfig, "not a valid git config\n");
      Object.defineProperty(os, "devNull", { ...devNull, value: badConfig });
      run(repo, ["init", "-q"]);
      expect(fs.existsSync(path.join(repo, ".git", "config"))).toBe(true);
    } finally {
      Object.defineProperty(os, "devNull", devNull);
      fs.rmSync(repo, { recursive: true, force: true });
    }
  });

  it.each([["LF", "\n"], ["CRLF", "\r\n"]])("preserves the final blank line when saving a hunk (bug #6320, %s)", (_name, eol) => {
    const repo = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-hunk-blank-"));
    try {
      const target = path.join(repo, "a.txt");
      const bytes = (...lines: string[]) => lines.map((line) => line + eol).join("");
      run(repo, ["init", "-q"]);
      fs.writeFileSync(target, bytes("one", "two", ""));
      run(repo, ["add", "a.txt"]);
      fs.writeFileSync(target, bytes("one", "two changed", ""));
      const [file] = parseDiff(run(repo, ["diff"]));
      const shown = hunkNewText(file.hunks[0]);
      // What the textarea shows for that hunk, saved as it is.
      expect(editPatch(file, 0, shown)).toBeNull();
      const patch = editPatch(file, 0, shown.replace("two changed", "two edited"))!;
      run(repo, ["apply", "--recount", ...(zeroContext(patch) ? ["--unidiff-zero"] : [])], patch);
      expect(fs.readFileSync(target, "utf8")).toBe(bytes("one", "two edited", ""));
    } finally {
      fs.rmSync(repo, { recursive: true, force: true });
    }
  });
});
