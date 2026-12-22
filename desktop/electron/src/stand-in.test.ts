import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { deleteProjectFolder, folderName } from "../e2e/stand-in";

describe("folderName", () => {
  it("reads the last part of a path, with either separator", () => {
    expect(folderName("/tmp/work/site")).toBe("site");
    expect(folderName("C:\\Temp\\work\\site")).toBe("site");
    expect(folderName("C:\\Temp\\work/site\\")).toBe("site");
  });
});

describe("deleteProjectFolder", () => {
  let scratch: string;
  let home: string;
  let projects: string;
  let outside: string;
  beforeEach(() => {
    scratch = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-stand-in-")));
    home = path.join(scratch, "home");
    projects = path.join(home, "ragon-projects", "local");
    outside = path.join(scratch, "outside");
    for (const folder of [path.join(projects, "gone"), path.join(projects, "kept"), path.join(outside, "gone")]) fs.mkdirSync(folder, { recursive: true });
  });
  afterEach(() => fs.rmSync(scratch, { recursive: true, force: true }));

  it("deletes the one project's folder", () => {
    expect(deleteProjectFolder(home, "gone")).toBe(path.join(projects, "gone"));
    expect(fs.readdirSync(projects)).toEqual(["kept"]);
  });

  it("refuses a name that leaves the projects' folder", () => {
    for (const name of ["", ".", "..", "../../../outside", "kept/../../local"]) expect(() => deleteProjectFolder(home, name)).toThrow("not a project folder");
    expect(fs.readdirSync(projects)).toEqual(["gone", "kept"]);
    expect(fs.existsSync(outside)).toBe(true);
  });

  it("refuses a folder, or a parent, that is a link out of the home", () => {
    fs.symlinkSync(outside, path.join(projects, "link"), "junction");
    expect(() => deleteProjectFolder(home, "link")).toThrow("not a project folder");
    fs.rmSync(projects, { recursive: true });
    fs.symlinkSync(outside, projects, "junction");
    expect(() => deleteProjectFolder(home, "gone")).toThrow("not a project folder");
    expect(fs.existsSync(path.join(outside, "gone"))).toBe(true);
  });
});
