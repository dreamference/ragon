// The data folder's rule against the cases `ragon app` is held to too
// (ragon-rs/vectors/app-data-folder.json).

import { describe, expect, it } from "vitest";

import appConfig from "../app.json";
import { dataFolder, homeFolder } from "./data-folder";
import vectors from "../../../ragon-rs/vectors/app-data-folder.json";

interface Case {
  name: string;
  platform: string;
  env: Record<string, string>;
  expected: string | null;
}

describe("the data folder", () => {
  it("is named after the app's identifier", () => {
    expect(vectors.identifier).toBe(appConfig.identifier);
  });

  for (const each of vectors.cases as Case[]) {
    it(each.name, () => {
      expect(dataFolder(each.platform, each.env, vectors.identifier)).toBe(each.expected);
    });
  }
});

describe("the home folder", () => {
  const there = () => true;

  it("is USERPROFILE on Windows, as it is for `ragon` and the data folder", () => {
    expect(homeFolder("win32", { USERPROFILE: "D:\\scratch", HOME: "/c/Users/u" }, there)).toBe("D:\\scratch");
    expect(homeFolder("win32", { USERPROFILE: "\\\\host\\share\\u" }, there)).toBe("\\\\host\\share\\u");
  });

  it.runIf(process.platform === "win32")("is a folder that is there, not a file or a missing one", () => {
    expect(homeFolder("win32", { USERPROFILE: __dirname })).toBe(__dirname);
    expect(homeFolder("win32", { USERPROFILE: __filename })).toBeNull();
    expect(homeFolder("win32", { USERPROFILE: `${__dirname}\\missing` })).toBeNull();
  });

  it("is left to Electron without the full path of a folder there, and on the other systems", () => {
    expect(homeFolder("win32", {}, there)).toBeNull();
    expect(homeFolder("win32", { USERPROFILE: "" }, there)).toBeNull();
    expect(homeFolder("win32", { USERPROFILE: "scratch" }, there)).toBeNull();
    expect(homeFolder("win32", { USERPROFILE: "D:\\gone" }, () => false)).toBeNull();
    expect(homeFolder("linux", { HOME: "/home/u", USERPROFILE: "D:\\scratch" }, there)).toBeNull();
    expect(homeFolder("darwin", { HOME: "/Users/u" }, there)).toBeNull();
  });
});
