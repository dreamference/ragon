import { afterEach, describe, expect, test, vi } from "vitest";
import {
  BAD_DRIVES, BAD_NAMES, FOLDERS, GOOD_NAMES, LEANING, leaningPaths, PARTS, startingPaths, threadFolders, UNCLEAR_FOLDERS, WINDOWS_PATHS, type Folder,
} from "../test/support/path-forms";
import { fileNamed } from "./answers";

describe("the file a path names", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });
  /** Where this process stands, on any drive, must not be asked. */
  const nowhere = () => vi.spyOn(process, "cwd").mockImplementation(() => {
    throw new Error("the folder of the process was asked for");
  });

  describe.each(Object.keys(FOLDERS) as Folder[])("Windows, the thread's folder: %s", (folder) => {
    test.each(WINDOWS_PATHS)("%s: %j", (_name, file, names) => {
      nowhere();
      expect(fileNamed(file, FOLDERS[folder], true)).toBe(names[folder]);
    });
  });

  test.each(UNCLEAR_FOLDERS)("Windows, a folder that does not say where it is: %j", (folder) => {
    nowhere();
    for (const file of ["a.txt", "C:a.txt", "\\a.txt", "/a.txt"]) expect(fileNamed(file, folder, true), file).toBeNull();
    for (const file of ["C:\\src\\a.txt", "\\\\other\\share\\a.txt"]) expect(fileNamed(file, folder, true)).toBe(file);
  });

  describe.each(PARTS)("Windows, every name in one part of a path: %s", (part) => {
    test.each(GOOD_NAMES[part])("known with %j", (name) => {
      nowhere();
      for (const file of startingPaths(part, name)) {
        const known = fileNamed(file, null, true);
        expect(known, file).not.toBeNull();
        // The name of a file is a path that names it, by itself, from anywhere.
        for (const folder of [null, ...Object.values(FOLDERS)]) expect(fileNamed(known!, folder, true), file).toBe(known);
      }
      for (const file of leaningPaths(part, name)) {
        expect(fileNamed(file, "C:\\work", true), file).toMatch(/^c:\\/i);
        expect(fileNamed(file, null, true), file).toBeNull();
      }
      for (const folder of threadFolders(part, name)) for (const file of LEANING) expect(fileNamed(file, folder, true), `${file} from ${folder}`).not.toBeNull();
    });

    test.each(BAD_NAMES[part])("not known with %s: %j", (_fault, name) => {
      nowhere();
      for (const file of [...startingPaths(part, name), ...leaningPaths(part, name)]) {
        for (const folder of Object.values(FOLDERS)) expect(fileNamed(file, folder, true), `${JSON.stringify(file)} from ${folder}`).toBeNull();
      }
      for (const folder of threadFolders(part, name)) {
        for (const file of [...LEANING, "C:a.txt"]) expect(fileNamed(file, folder, true), `${file} from ${JSON.stringify(folder)}`).toBeNull();
        expect(fileNamed("D:\\src\\a.txt", folder, true)).toBe("D:\\src\\a.txt");
      }
    });
  });

  test.each(BAD_DRIVES)("Windows, no letter of a drive: %j", (file) => {
    nowhere();
    for (const folder of Object.values(FOLDERS)) expect(fileNamed(file, folder, true)).toBeNull();
    expect(fileNamed("a.txt", file, true)).toBeNull();
  });

  test.each<[string, string | null, string | null]>([
    ["", "/work", null], ["a\0.txt", "/work", null], ["a.txt", null, null], ["a.txt", "", null], ["a.txt", "work", null],
    ["a.txt", "/work", "/work/a.txt"], ["../a.txt", "/work", "/a.txt"], ["/srv/a.txt", null, "/srv/a.txt"], ["/srv/a.txt", "work", "/srv/a.txt"],
    // Names like any other there.
    ["C:a.txt", "/work", "/work/C:a.txt"], ["C:\\a.txt", null, null], ["\\a.txt", "/work", "/work/\\a.txt"], ["/srv/nul", null, "/srv/nul"], ["a.txt.", "/work", "/work/a.txt."],
  ])("Linux and macOS: %j from %j", (file, folder, named) => {
    nowhere();
    expect(fileNamed(file, folder, false)).toBe(named);
  });
});
