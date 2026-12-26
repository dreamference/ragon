import { afterEach, describe, expect, test, vi } from "vitest";
import { FOLDERS, UNCLEAR_FOLDERS, WINDOWS_PATHS, type Folder } from "../test/support/path-forms";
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
