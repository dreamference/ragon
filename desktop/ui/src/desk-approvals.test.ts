import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { DeskApprovalCard } from "./DeskView";
import { fileChangePaths, isInside, plainApproval, readCommand, shellWords, unwrapShell, UNDO_NOTE } from "./desk-approvals";

const ROOT = "/home/u/Documents/Ragon/budget";
const cmd = (command: string, extra: Record<string, unknown> = {}) => plainApproval("item/commandExecution/requestApproval", { command, cwd: ROOT, ...extra }, ROOT)!;

describe("reading a command", () => {
  it("takes quotes off and unwraps a shell", () => {
    expect(shellWords(`rm -f "my file.docx" 'b c'`)).toEqual(["rm", "-f", "my file.docx", "b c"]);
    expect(unwrapShell(`/bin/bash -lc "rm -f old.docx"`)).toBe("rm -f old.docx");
    expect(unwrapShell(`pwsh -Command Remove-Item -Force a.txt`)).toBe("Remove-Item -Force a.txt");
  });
  it("names deletes, forced or not, moves, copies and overwrites", () => {
    expect(readCommand("rm -rf old")).toMatchObject({ kind: "delete-forced", targets: ["old"] });
    expect(readCommand("rm old.txt")).toMatchObject({ kind: "delete", targets: ["old.txt"] });
    expect(readCommand("Remove-Item -Force a.txt")).toMatchObject({ kind: "delete-forced" });
    expect(readCommand("mv a.txt Archive")).toMatchObject({ kind: "move", targets: ["a.txt", "Archive"] });
    expect(readCommand("cp a.txt b.txt")).toMatchObject({ kind: "copy" });
    expect(readCommand("echo hi > notes.txt")).toMatchObject({ kind: "overwrite", targets: ["notes.txt"] });
    expect(readCommand("sed -i s/a/b/ report.md")).toMatchObject({ kind: "overwrite", targets: ["report.md"] });
    expect(readCommand("ls -la")).toMatchObject({ kind: "other" });
    expect(readCommand("echo hi > /dev/null").kind).toBe("other");
  });
  it("tells inside from outside the task folder", () => {
    expect(isInside(ROOT, "a/b.txt")).toBe(true);
    expect(isInside(ROOT, `${ROOT}/a.txt`)).toBe(true);
    expect(isInside(ROOT, "../other/a.txt")).toBe(false);
    expect(isInside(ROOT, "/etc/hosts")).toBe(false);
    expect(isInside(ROOT, "~/notes")).toBe(false);
    expect(isInside(ROOT, `${ROOT}-2/a`)).toBe(false);
    expect(isInside(ROOT, "a/../../x")).toBe(false);
  });
});

describe("a command approval in plain words", () => {
  it("says a forced delete in the folder is permanent and that Undo covers it", () => {
    const view = cmd("rm -f budget.xlsx");
    expect(view.sentence).toBe("Ragon wants to delete “budget.xlsx” permanently, without asking again (rm).");
    expect(view.undoNote).toBe(UNDO_NOTE);
    expect(view.details).toContainEqual({ label: "Command", value: "rm -f budget.xlsx" });
    expect(view.details).toContainEqual({ label: "Folder it runs in", value: ROOT });
  });
  it("names a move into a folder", () => {
    const view = cmd(`bash -lc "mv a.docx b.docx Archive"`);
    expect(view.sentence).toBe("Ragon wants to move “a.docx” and “b.docx” into “Archive”.");
    expect(view.undoNote).toBe(UNDO_NOTE);
  });
  it("does not promise Undo outside the folder", () => {
    const view = cmd("rm -rf ../Photos");
    expect(view.sentence).toContain("This reaches outside this folder.");
    expect(view.undoNote).toBeNull();
    expect(cmd("rm /etc/hosts").undoNote).toBeNull();
  });
  it("words an escalation for files outside the folder from additionalPermissions", () => {
    const view = cmd("python3 build.py", { reason: "needs to save to Downloads", additionalPermissions: { fileSystem: { write: ["/home/u/Downloads"] } } });
    expect(view.sentence).toBe("Ragon wants permission to change files outside this folder: “/home/u/Downloads”.");
    expect(view.undoNote).toBeNull();
    expect(view.details).toContainEqual({ label: "Wants to write in", value: "/home/u/Downloads" });
  });
  it("says what an unknown command is for from its reason, and names the network", () => {
    const view = cmd("curl https://example.org", { reason: "fetch the exchange rate", networkApprovalContext: { host: "example.org" } });
    expect(view.sentence).toBe("Ragon wants to run a command: fetch the exchange rate. It also wants to reach the network (example.org).");
    expect(view.undoNote).toBeNull();
    expect(view.details).toContainEqual({ label: "Network", value: "example.org" });
    expect(cmd("ls").sentence).toBe("Ragon wants to run a command on this computer.");
  });
  it("does not read a chained line as its first command", () => {
    for (const line of ["mv a b && rm -rf /etc", "ls; rm -f a", "cat a | tee b", "echo $(rm -f a)", "rm -f a\nrm -f b", "echo `rm a`"]) {
      const view = cmd(line);
      expect(view.sentence, line).toBe("Ragon wants to run several commands in a row.");
      expect(view.undoNote, line).toBeNull();
    }
  });
  it("uses Codex's own reading when the command only looks", () => {
    expect(cmd("grep -r tax .", { commandActions: [{ type: "search", command: "grep", query: "tax", path: null }] }).sentence).toBe("Ragon wants to look at files.");
  });
  it("says airgapped is on when a command wants the network", () => {
    expect(cmd("curl x.org", { networkApprovalContext: { host: "x.org", protocol: "https" } }).sentence).not.toContain("Airgapped");
    expect(plainApproval("item/commandExecution/requestApproval", { command: "curl x.org", cwd: ROOT, networkApprovalContext: { host: "x.org" } }, ROOT, [], true)!.sentence).toContain("Airgapped is on: allowing lets it reach the network.");
  });
  it("says write-over for a redirect inside the folder", () => {
    expect(cmd("echo done > notes.txt").sentence).toBe("Ragon wants to write over “notes.txt”.");
  });
  it("never says thread or session, and leaves other requests to the developer card", () => {
    const all = [cmd("rm -f a"), cmd("ls"), plainApproval("item/fileChange/requestApproval", {}, ROOT)!].map((v) => JSON.stringify([v.title, v.sentence, v.undoNote, v.choices.map((c) => [c.label, c.title])])).join(" ");
    expect(all).not.toMatch(/thread|session/i);
    expect(plainApproval("item/permissions/requestApproval", {}, ROOT)).toBeNull();
    expect(plainApproval("execCommandApproval", {}, ROOT)).toBeNull();
  });
});

describe("the answers", () => {
  it("maps Allow, Allow for this task and Don't allow to the native decisions", () => {
    const view = cmd("rm -f a");
    expect(view.choices.map((c) => [c.label, c.decision])).toEqual([
      ["Allow", "accept"],
      ["Allow for this task", "acceptForSession"],
      ["Don't allow", "decline"],
      ["Stop the task", "cancel"],
    ]);
  });
  it("offers only what the request lists", () => {
    const view = cmd("rm -f a", { availableDecisions: ["accept", "decline", { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["rm"] } }] });
    expect(view.choices.map((c) => c.decision)).toEqual(["accept", "decline"]);
  });
});

describe("a file-change approval in plain words", () => {
  it("names a folder outside the task folder, with the technical paths under details", () => {
    const view = plainApproval("item/fileChange/requestApproval", { reason: "write the export", grantRoot: "/home/u/Downloads" }, ROOT)!;
    expect(view.sentence).toBe("Ragon wants to change files in a folder outside this one: “/home/u/Downloads”.");
    expect(view.undoNote).toBeNull();
    expect(view.details).toContainEqual({ label: "Folder", value: "/home/u/Downloads" });
  });
  it("names outside files, and inside files with Undo", () => {
    const outside = plainApproval("item/fileChange/requestApproval", {}, ROOT, ["/etc/hosts"])!;
    expect(outside.sentence).toBe("Ragon wants to change “/etc/hosts”, outside this folder.");
    expect(outside.undoNote).toBeNull();
    const inside = plainApproval("item/fileChange/requestApproval", {}, ROOT, [`${ROOT}/report.docx`, "notes.txt"])!;
    expect(inside.sentence).toBe("Ragon wants to change “report.docx” and “notes.txt”.");
    expect(inside.undoNote).toBe(UNDO_NOTE);
    expect(inside.details).toContainEqual({ label: "Files", value: `${ROOT}/report.docx\nnotes.txt` });
  });
  it("finds the paths of the item the request is about", () => {
    const turns = [{ items: [{ type: "fileChange", id: "i1", changes: [{ path: "a.txt" }, { path: "b.txt" }] }, { type: "fileChange", id: "i2", changes: [{ path: "c" }] }] }];
    expect(fileChangePaths(turns, { itemId: "i1" })).toEqual(["a.txt", "b.txt"]);
    expect(fileChangePaths(turns, { itemId: "nope" })).toEqual([]);
    expect(fileChangePaths(turns, {})).toEqual([]);
  });
});

describe("the card", () => {
  const html = (command: string) => renderToStaticMarkup(createElement(DeskApprovalCard, { view: cmd(command), onAnswer: () => {} }));
  it("shows the sentence and the buttons, and hides the command until Show details", () => {
    const markup = html("rm -f budget.xlsx");
    expect(markup).toContain("Ragon wants to delete");
    expect(markup).toContain(UNDO_NOTE);
    expect(markup).toContain("Show details");
    expect(markup).not.toContain("<pre>rm -f budget.xlsx</pre>");
    for (const label of ["Allow", "Allow for this task", "Don&#x27;t allow"]) expect(markup).toContain(`>${label}</button>`);
  });
});
