// Dev containers (spec IE-3). In a dev container (or an attached container) the extension runs
// inside the container, because its kind is "workspace", and it uses a `ragon` installed in that
// container, never the host's. When none is installed it offers the install command and does
// nothing else: no child is started and nothing is installed by the extension itself. A container
// session reaches the node exactly as a local one does: this module adds no proxy, port or
// environment, so the spawn specification is the same in both places.

import { accessSync, constants, statSync } from "node:fs";
import { delimiter, join } from "node:path";

/** The editor's `env.remoteName` values that mean "inside a container". */
export const CONTAINER_REMOTES: readonly string[] = ["dev-container", "attached-container"];

/** The install command the release publishes (the same line the installation page shows). */
export const INSTALL_COMMAND = "curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash";

export type Placement = "local" | "container";

export function placement(remoteName: string | undefined): Placement {
  return remoteName !== undefined && CONTAINER_REMOTES.includes(remoteName) ? "container" : "local";
}

/** What the lookup needs from the machine the extension runs on (the container's, in a container). */
export interface Probe {
  env: Record<string, string | undefined>;
  isExecutable(path: string): boolean;
}

/** True only for an executable regular file (a directory named `ragon` is searchable but not a binary). */
export function isExecutableFile(path: string): boolean {
  try {
    if (!statSync(path).isFile()) return false;
    accessSync(path, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/** Finds `ragon` on this machine's PATH, then in the installer's user folder; undefined when absent. */
export function findRagon(probe: Probe): string | undefined {
  const dirs = (probe.env.PATH ?? "").split(delimiter).filter((d) => d !== "");
  const home = probe.env.HOME;
  if (home) dirs.push(join(home, ".local", "bin"));
  for (const dir of dirs) {
    const candidate = join(dir, "ragon");
    if (probe.isExecutable(candidate)) return candidate;
  }
  return undefined;
}

export type Startup =
  | { kind: "ready"; placement: Placement; ragon: string }
  | { kind: "install-offer"; command: string };

/**
 * A local machine without `ragon` keeps today's behaviour (the panel's own gate handles it), so only a
 * container turns a missing binary into an install offer.
 */
export function startup(remoteName: string | undefined, probe: Probe): Startup | undefined {
  const where = placement(remoteName);
  const ragon = findRagon(probe);
  if (ragon) return { kind: "ready", placement: where, ragon };
  return where === "container" ? { kind: "install-offer", command: INSTALL_COMMAND } : undefined;
}

/** The editor calls the container check needs; the extension passes the real ones. */
export interface Notifier {
  offer(message: string, action: string): Thenable<string | undefined>;
  copy(text: string): Thenable<void>;
}

/** Shows the one-sentence offer; the only action is copying the command. Nothing is run. */
export async function offerInstall(notifier: Notifier, message: string, action: string): Promise<boolean> {
  const chosen = await notifier.offer(message, action);
  if (chosen !== action) return false;
  await notifier.copy(INSTALL_COMMAND);
  return true;
}
