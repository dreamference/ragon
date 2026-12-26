// The parity backlog's end-to-end sessions (specs/DREAMFERENCE_RAGON_DESKTOP.md §16): the packaged
// main process and page against the scripted stand-in for `ragon app-server` (stand-in.ts), under a
// scratch HOME, hidden. Each item has its own `backlog-<n>.e2e.ts` (`backlog.e2e.ts` is B2's).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect, type ElectronApplication, type Page } from "@playwright/test";

import { closeApp, launch, mode } from "./apps";

import { projectFolders, runs, writeStandIn, workIn } from "./stand-in";
import { homeEnv } from "./node-bin";

export const main = path.join(__dirname, "..", ".vite", "build", "early-bootstrap.cjs");

export interface Session {
  app: ElectronApplication;
  page: Page;
  home: string;
  close: () => Promise<void>;
}

export interface OpenOptions {
  /** Writes into the scratch HOME before the app starts. */
  prepare?: (home: string) => void;
  /** More environment for the app (and so for the stand-in it starts). */
  env?: Record<string, string | undefined>;
  /** The real launcher to use for Night Shift commands, if this test needs it. */
  nightLauncher?: string;
  /** More command-line switches for Electron. */
  args?: string[];
  /** Waits for the stand-in's threads in the sidebar (true unless the stand-in lists none). */
  waitForThreads?: boolean;
  /** A scratch HOME of the test's own, kept at close: the same computer started again. */
  home?: string;
}

export async function open(options: OpenOptions = {}): Promise<Session> {
  const home = options.home ?? fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-backlog-"));
  const codexHome = path.join(home, ".ragon");
  const askRoot = path.join(codexHome, "ask");
  const { fetcher, website } = projectFolders(home);
  for (const folder of [path.join(askRoot, "q-1a2b3c"), fetcher, website]) fs.mkdirSync(folder, { recursive: true });
  options.prepare?.(home);
  const ragon = writeStandIn(home, askRoot, options.nightLauncher);
  const app = await launch({
    // E2E_HEADLESS=1 (with any DISPLAY value) runs without a window: nothing opens on a desktop.
    args: [main, ...(process.env.E2E_HEADLESS ? ["--ozone-platform=headless"] : []), ...(options.args ?? [])],
    env: { ...process.env, ...homeEnv(home), XDG_CONFIG_HOME: path.join(home, ".config"), CODEX_HOME: codexHome, RAGON_BIN: ragon, RAGON_ADMIN: ragon, RAGON_HIDDEN: "1", ...options.env },
  });
  const page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  await page.emulateMedia({ reducedMotion: "reduce" });
  if (options.waitForThreads !== false) await page.locator(".thread", { hasText: "GB10" }).waitFor({ timeout: 30_000 });
  return {
    app, page, home,
    close: async () => {
      await closeApp(app);
      if (options.home) return;
      // The app may still be writing as it exits: try the removal again for a moment.
      fs.rmSync(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
    },
  };
}

/** How many `ragon app-server` processes the app started: always one. */
export const appServers = (home: string) => runs(home).filter((args) => args.includes("app-server")).length;

/** The window's preferences file under the scratch HOME. */
export const prefsFile = (home: string) => path.join(home, ".local", "share", "dev.dreamference.ragon", "prefs.json");

/** The window's preferences as written so far. */
export const readPrefs = (home: string): Record<string, unknown> => JSON.parse(fs.readFileSync(prefsFile(home), "utf8"));

/** Starts a new Work thread in the fetcher project with `text` as its first message. */
export async function startWork(app: ElectronApplication, page: Page, home: string, text: string): Promise<void> {
  await mode(page, "Work");
  await workIn(app, page, projectFolders(home).fetcher);
  await page.locator(".composer textarea").fill(text);
  await page.keyboard.press("Enter");
  await expect(page.locator(".composer textarea")).toHaveValue("");
}
