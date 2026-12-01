import fs from "node:fs";
import paths from "../../../ragon-rs/node-locator/netbird-paths.json";

/**
 * NetBird's client, found only at the fixed places of `ragon-rs/node-locator/netbird-paths.json`:
 * the one list the launcher reads too (REMOTE_ACCESS §16.1.2, row R10). `PATH` is never consulted,
 * so a `netbird` another user can write to is not run in its place. A GUI launch has a short
 * `PATH` anyway.
 */
export const NETBIRD_ROOT_ENV = "RAGON_NETBIRD_ROOT";

type Platform = "linux" | "macos" | "windows";

export function netbirdPlatform(platform: NodeJS.Platform = process.platform): Platform {
  return platform === "win32" ? "windows" : platform === "darwin" ? "macos" : "linux";
}

/** The candidate places, first match first. `root` is the test seam: every place is looked up under it. */
export function netbirdCandidates(
  platform: Platform,
  root: string | undefined = process.env[NETBIRD_ROOT_ENV] || undefined,
  programFiles: string | undefined = process.env.ProgramFiles,
): string[] {
  const list: string[] = (paths as Record<string, unknown>)[platform] as string[] ?? [];
  return list.map((entry) => {
    if (entry.startsWith("%ProgramFiles%")) {
      const base = root ? `${root}/ProgramFiles` : programFiles || "C:\\Program Files";
      return base + entry.slice("%ProgramFiles%".length);
    }
    return (root ?? "") + entry;
  });
}

export function netbirdPath(platform: NodeJS.Platform = process.platform, root?: string): string | null {
  for (const candidate of netbirdCandidates(netbirdPlatform(platform), root)) {
    try {
      if (fs.statSync(candidate).isFile()) return candidate;
    } catch {
      // Not here.
    }
  }
  return null;
}
