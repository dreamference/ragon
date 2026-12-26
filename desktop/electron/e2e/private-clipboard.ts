// The clipboard is the person's: a spec that writes it cannot give back everything it held (Electron writes
// one format at a time, and on X11 the contents go with the program that owns them). So such a case runs
// only where the clipboard is nobody's (tracker #4185).
import { test } from "@playwright/test";

/** Why the clipboard here may be somebody's, or "" when it is this run's own. */
export function clipboardInUse(env: NodeJS.ProcessEnv = process.env, platform: NodeJS.Platform = process.platform): string {
  if (env.GITHUB_ACTIONS === "true" && env.RUNNER_ENVIRONMENT === "github-hosted") return "";
  // xvfb-run's own X server: its cookie lies in the folder it made for this run.
  if (platform === "linux" && /\/xvfb-run\.[^/]+\/Xauthority$/.test(env.XAUTHORITY ?? "")) return "";
  return "it writes the clipboard, which here may be yours: it runs under xvfb-run (Linux) or on a hosted runner";
}

/** Skips the running case, and says why, unless the clipboard is this run's own. */
export function needsOwnClipboard(): void {
  const why = clipboardInUse();
  if (why) console.warn(`${test.info().title}: not run: ${why}`);
  test.skip(why !== "", why);
}

/** Keeps Electron on the run's X display: with a Wayland session in the environment it would take that one. */
export const ownDisplayArgs = process.platform === "linux" ? ["--ozone-platform=x11"] : [];
