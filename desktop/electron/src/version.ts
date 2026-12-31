// `Ragon --version`: the app's version and the bundled `ragon`'s, then exit 0, before anything
// else the app does (no window, no app-server, no single-instance lock, no D-Bus), so it answers
// with no display and any HOME. `ragon` is not run: its version is the line forge.config.js's
// `prePackage` hook wrote into `resources/` at build time. No `electron` import, so it is tested
// as is.

import fs from "node:fs";
import path from "node:path";

/** The file beside the bundled `ragon` holding its `--version` line (forge.config.js writes it). */
export const RAGON_VERSION_FILE = "ragon.version";

/** The file holding the release this app was packaged as, in full (forge.config.js writes it). */
export const APP_VERSION_FILE = "app.version";

/**
 * The release this app was packaged as. Windows' version resource has room for four numbers only,
 * so `app.getVersion()` says `0.9.9.2` for its candidate `0.9.9.2-rc.1`; the stamp keeps the name.
 *
 * @param appVersion - `app.getVersion()`, for an app that is not packaged or has no stamp
 */
export function releaseVersion(
  appVersion: string,
  resourcesPath: string | null,
  read: (file: string) => string = (file) => fs.readFileSync(file, "utf8"),
): string {
  if (resourcesPath === null) return appVersion;
  try {
    return read(path.join(resourcesPath, APP_VERSION_FILE)).trim() || appVersion;
  } catch {
    return appVersion;
  }
}

/** Whether the command line asks for the version. */
export function wantsVersion(args: readonly string[]): boolean {
  return args.includes("--version");
}

/**
 * What `--version` prints: `<product> <version>`, then the bundled `ragon`'s version line.
 *
 * @param resourcesPath - the packaged app's resources folder, or `null` when not packaged
 */
export function versionText(
  productName: string,
  appVersion: string,
  resourcesPath: string | null,
  read: (file: string) => string = (file) => fs.readFileSync(file, "utf8"),
): string {
  let ragon = "ragon: not bundled";
  if (resourcesPath !== null) {
    try {
      ragon = read(path.join(resourcesPath, RAGON_VERSION_FILE)).split("\n")[0].trim() || "ragon: version unknown";
    } catch {
      // No file: no `ragon` was staged when the app was packaged.
    }
  }
  return `${productName} ${releaseVersion(appVersion, resourcesPath, read)}\n${ragon}\n`;
}
