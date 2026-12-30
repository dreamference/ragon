import fs from "node:fs";
import fsPromises from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import unicodeProjects from "../../../ragon-rs/vectors/project-folder-names.json";
import { Refusal, accountSegment, createFolder, ownFolder, relativeParts, removeEmptyFolder, safeFolderName, writeProjectFile, FILE_LIMIT } from "./projectfolders";
import { skipWithoutLinks } from "./symlink-support";

let scratch: string;
let home: string;
beforeEach(() => {
  scratch = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "projfold-")));
  home = path.join(scratch, ".ragon");
  fs.mkdirSync(home);
});
afterEach(() => fs.rmSync(scratch, { recursive: true, force: true }));

describe("a project's own folder in the desktop app", () => {
  it("failed_upload_leaves_no_partial_file (bug #5623)", async () => {
    const folder = await createFolder(home, "local", "My project");
    const bytes = Buffer.from("complete upload");
    const writeFile = fsPromises.writeFile.bind(fsPromises);
    const fault = vi.spyOn(fsPromises, "writeFile").mockImplementationOnce(async (target, _data, options) => {
      await writeFile(target, bytes.subarray(0, 3), options);
      throw Object.assign(new Error("No space left"), { code: "ENOSPC" });
    });
    try {
      await expect(writeProjectFile(home, "local", folder, "note.txt", bytes))
        .rejects.toMatchObject({ code: "ENOSPC" });
    } finally {
      fault.mockRestore();
    }
    expect(fs.readdirSync(folder)).toEqual([]);
    await expect(writeProjectFile(home, "local", folder, "note.txt", bytes)).resolves.toBe("note.txt");
    expect(fs.readFileSync(path.join(folder, "note.txt"))).toEqual(bytes);
  });

  it("makes the same folder names as ragon web", () => {
    // The cases of a_name_makes_a_safe_folder_name_in_any_script (ragon-rs/web/src/project_folders.rs).
    expect(safeFolderName("API performance")).toBe("api-performance");
    expect(safeFolderName("  ../../etc/passwd ")).toBe("etc-passwd");
    expect(safeFolderName("Проект №1")).toBe("проект-1");
    expect(safeFolderName("计划 Q3")).toBe("计划-q3");
    expect(safeFolderName(".hidden")).toBe("hidden");
    expect(safeFolderName("CON")).toBe("con-project");
    expect(safeFolderName("!!! ...")).toBeNull();
    expect(Array.from(safeFolderName("a".repeat(300))!)).toHaveLength(64);
  });

  it("names the account by its served user name, else local", async () => {
    expect(await accountSegment(home)).toBe("local");
    fs.mkdirSync(path.join(home, "web"));
    fs.writeFileSync(path.join(home, "web", "served-account.json"), JSON.stringify({ user_id: "u-7", username: "Ann" }));
    expect(await accountSegment(home)).toBe("ann");
  });

  it("refuses a second project of the same name and writes only inside the account's own folders", async (context) => {
    const made = await createFolder(home, "ann", "My App");
    expect(made).toBe(path.join(scratch, "ragon-projects", "ann", "my-app"));
    await expect(createFolder(home, "ann", "my app")).rejects.toMatchObject({ code: "taken", message: "You already have a project called my app." });
    expect(await writeProjectFile(home, "ann", made, "src/a.txt", Buffer.from("x"))).toBe("src/a.txt");
    expect(await writeProjectFile(home, "ann", made, "src/a.txt", Buffer.from("y"))).toBe("src/a (2).txt");
    const theirs = await createFolder(home, "bob", "My App");
    expect(await ownFolder(home, "ann", theirs)).toBeNull();
    await expect(writeProjectFile(home, "ann", theirs, "a.txt", Buffer.from("x"))).rejects.toBeInstanceOf(Refusal);
    await expect(writeProjectFile(home, "ann", made, "big.bin", Buffer.alloc(FILE_LIMIT + 1))).rejects.toMatchObject({ code: "too-large" });
    skipWithoutLinks(context);
    fs.symlinkSync(scratch, path.join(made, "out"));
    await expect(writeProjectFile(home, "ann", made, "out/x.txt", Buffer.from("x"))).rejects.toMatchObject({ code: "bad-path" });
    for (const bad of ["", "../x", "/etc/x", "a//b", ".git/config", "a\\b", "C:x", ".git.", "a/.git /x", "nul.txt", "CON", "com1.log", "x.", "x "]) expect(() => relativeParts(bad), bad).toThrow(Refusal);
    expect(await removeEmptyFolder(home, "ann", made)).toBe(false);
    const empty = await createFolder(home, "ann", "empty");
    expect(await removeEmptyFolder(home, "ann", empty)).toBe(true);
  });
});

it("uses the same Unicode project folders as Web (bug #5645)", async () => {
  const home = await fs.promises.mkdtemp(path.join(os.tmpdir(), "ragon-project-unicode-"));
  const codexHome = path.join(home, ".ragon");
  try {
    for (const [index, { title, equivalent, folder, legacy }] of unicodeProjects.entries()) {
      const account = `new-${index}`;
      expect(path.basename(await createFolder(codexHome, account, title))).toBe(folder);
      await expect(createFolder(codexHome, account, equivalent)).rejects.toMatchObject({ code: "taken" });

      const legacyAccount = `legacy-${index}`;
      const legacyPath = path.join(home, "ragon-projects", legacyAccount, legacy);
      await fs.promises.mkdir(legacyPath, { recursive: true });
      await expect(createFolder(codexHome, legacyAccount, title)).rejects.toMatchObject({ code: "taken" });
      expect(await ownFolder(codexHome, legacyAccount, legacyPath)).not.toBeNull();
      expect(await fs.promises.readdir(path.dirname(legacyPath))).toEqual([legacy]);
    }
  } finally {
    await fs.promises.rm(home, { recursive: true, force: true });
  }
});
