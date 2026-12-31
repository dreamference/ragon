import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { APP_VERSION_FILE, RAGON_VERSION_FILE, releaseVersion, versionText, wantsVersion } from "./version";

describe("--version", () => {
  it("is asked for by --version only", () => {
    expect(wantsVersion(["--version"])).toBe(true);
    expect(wantsVersion(["--work", "--version"])).toBe(true);
    expect(wantsVersion([])).toBe(false);
    expect(wantsVersion(["--work", "--cwd", "/home/u/p"])).toBe(false);
  });

  it("prints the app's version and the bundled ragon's, read from the stamp", () => {
    const read = (file: string) => {
      expect(file).toBe(path.join("/opt/res", RAGON_VERSION_FILE));
      return "ragon 0.9.0\n";
    };
    expect(versionText("Ragon", "0.9.0", "/opt/res", read)).toBe("Ragon 0.9.0\nragon 0.9.0\n");
  });

  // bug #6639: the version resource drops the stamp, which About keeps.
  it.fails("prints the release the app was packaged as, as About says it", () => {
    const read = (file: string) =>
      file === path.join("/opt/res", APP_VERSION_FILE) ? "0.9.12+g18dc7bb2bc92\n" : "ragon 0.9.12\n";
    expect(versionText("Ragon", "0.9.12", "/opt/res", read)).toBe("Ragon 0.9.12+g18dc7bb2bc92\nragon 0.9.12\n");
  });

  it("says when no ragon is bundled or the app is not packaged", () => {
    const missing = () => {
      throw new Error("ENOENT");
    };
    expect(versionText("Ragon", "0.9.0", "/opt/res", missing)).toBe("Ragon 0.9.0\nragon: not bundled\n");
    expect(versionText("Ragon", "0.9.0", null, missing)).toBe("Ragon 0.9.0\nragon: not bundled\n");
    expect(versionText("Ragon", "0.9.0", "/opt/res", () => "\n")).toBe("Ragon 0.9.0\nragon: version unknown\n");
  });

  it("reads the file forge.config.js writes", () => {
    const config = fs.readFileSync(path.join(__dirname, "..", "forge.config.js"), "utf8");
    expect(config).toContain(`"${RAGON_VERSION_FILE}"`);
    expect(config).toContain(`"${APP_VERSION_FILE}"`);
  });

  it("keeps a candidate's full version where Windows' version resource drops it", () => {
    const read = (file: string) => {
      expect(file).toBe(path.join("/opt/res", APP_VERSION_FILE));
      return "0.9.9.2-rc.1\n";
    };
    expect(releaseVersion("0.9.9.2", "/opt/res", read)).toBe("0.9.9.2-rc.1");
    expect(releaseVersion("0.9.9.2", null, read)).toBe("0.9.9.2");
    expect(releaseVersion("0.9.9.2", "/opt/res", () => "\n")).toBe("0.9.9.2");
    expect(releaseVersion("0.9.9.2", "/opt/res", () => { throw new Error("ENOENT"); })).toBe("0.9.9.2");
  });

  it("is packaged with the full version of the release", async () => {
    const config = createRequire(__filename)("../forge.config.js");
    const resources = path.join(__dirname, "..", "resources");
    const stamp = path.join(resources, APP_VERSION_FILE);
    const made = !fs.existsSync(resources);
    const before = fs.existsSync(stamp) ? fs.readFileSync(stamp) : null;
    try {
      const packager: { extraResource?: string[] } = { extraResource: ["/a/ragon"] };
      config.stampAppVersion(packager, "0.9.9.2-rc.1");
      config.stampAppVersion(packager, "0.9.9.2-rc.1");
      expect(packager.extraResource).toEqual(["/a/ragon", stamp]);
      expect(releaseVersion("0.9.9.2", resources)).toBe("0.9.9.2-rc.1");
    } finally {
      if (before) fs.writeFileSync(stamp, before);
      else fs.rmSync(stamp, { force: true });
      if (made) fs.rmdirSync(resources);
    }
  });
});
