// The newest complete Linux build of this machine's architecture in a @vscode/test-electron cache.
// An interrupted extraction (no `is-complete` marker or no `code`) or a foreign-arch folder never counts.
import { existsSync, readdirSync } from "node:fs";
import path from "node:path";

/** @param {string} cachePath @returns {string | undefined} the build folder's name, or undefined. */
export function cachedBuild(cachePath) {
  try {
    return readdirSync(cachePath)
      .filter(
        (name) =>
          name.startsWith(`vscode-linux-${process.arch}-`) &&
          existsSync(path.join(cachePath, name, "is-complete")) &&
          existsSync(path.join(cachePath, name, "code")),
      )
      .sort()
      .at(-1);
  } catch {
    return undefined;
  }
}
