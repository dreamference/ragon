// Dev containers (spec IE-3). In a dev container (or an attached container) the extension runs
// inside the container, because its kind is "workspace", and it uses a `ragon` installed in that
// container, never the host's. When none is installed it offers the install command and does
// nothing else: no child is started and nothing is installed by the extension itself. A container
// session reaches the node exactly as a local one does: this module adds no proxy, port or
// environment. The offer is behind `[features] ide_dev_containers`, off by default.

import { readFileSync } from "node:fs";
import path from "node:path";
import { parse as parseToml } from "smol-toml";
import { requirementsFiles } from "../../../desktop/electron/src/ask";

/** The editor's `env.remoteName` values that mean "inside a container". */
export const CONTAINER_REMOTES: readonly string[] = ["dev-container", "attached-container"];

/** The install command the release publishes (the same line the installation page shows). */
export const INSTALL_COMMAND = "curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash";

export type Placement = "local" | "container";

export function placement(remoteName: string | undefined): Placement {
  return remoteName !== undefined && CONTAINER_REMOTES.includes(remoteName) ? "container" : "local";
}

function featureValue(file: string): unknown {
  try {
    const parsed = parseToml(readFileSync(file, "utf8")) as Record<string, unknown>;
    const features = (parsed.features ?? parsed.feature_requirements) as Record<string, unknown> | undefined;
    return features?.ide_dev_containers;
  } catch {
    return undefined;
  }
}

/**
 * Whether `[features] ide_dev_containers` is on: `true` in the user's `config.toml`, and no
 * requirements file says `false`. Missing or unreadable files leave the default, off.
 */
export function devContainersEnabled(codexHome: string | null, platform: NodeJS.Platform = process.platform): boolean {
  if (!codexHome) return false;
  if (requirementsFiles(codexHome, platform).some((file) => featureValue(file) === false)) return false;
  return featureValue(path.join(codexHome, "config.toml")) === true;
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
