// The entry point (`main` in package.json), as the Codex app's `early-bootstrap.js`: everything
// that must happen before Electron is ready — the privileged scheme, the switches that keep
// Chromium quiet on the network, the name and data folder — then `bootstrap`. `--version` comes
// first and is all that runs (src/version.ts). Next, an app at the old path of a machine that keeps two
// versions starts the installed one and ends (src/installed-version.ts).
//
// No GPU switches: Electron's defaults, as the Codex app runs
// (specs/DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md §3).

import fs from "node:fs";
import { app, dialog } from "electron";

import appConfig from "../app.json";
import { registerScheme } from "./app-protocol";
import { bootstrap } from "./bootstrap";
import { dataFolder, homeFolder } from "./data-folder";
import { applySwitches } from "./egress";
import { installedVersion, startInstead } from "./installed-version";
import { installLogRedaction } from "./log-redact";
import { versionText, wantsVersion } from "./version";

function start(): void {
  // Before the first line is written: every console line passes the log redaction.
  installLogRedaction();
  applySwitches();
  registerScheme();

  // The data folder is `ragon app`'s rule (data-folder.ts): `~/.local/share/<identifier>`, or
  // `%LOCALAPPDATA%\<identifier>` on Windows.
  app.setName(appConfig.productName);
  const data = dataFolder(process.platform, process.env, appConfig.identifier);
  if (data) app.setPath("userData", data);
  const home = homeFolder(process.platform, process.env);
  try {
    if (home) app.setPath("home", home);
  } catch (error) {
    // The account's own folder stays.
    console.error(`ragon-app: the home folder ${home} cannot be used: ${error instanceof Error ? error.message : String(error)}`);
  }

  app.whenReady().then(bootstrap).catch((error) => {
    console.error(`ragon-app: ${error instanceof Error ? error.message : String(error)}`);
    app.exit(1);
  });
}

/** The installed version runs instead: no window and no single-instance lock of this one. */
function handOver(command: readonly string[]): void {
  link().then((links) => startInstead(command, [...process.argv.slice(1), ...links])).then((code) => app.exit(code), refuse);
}

/** The `ragon://` link that started this app. A Mac sends it as an event, before the app is ready; elsewhere it is an argument. */
async function link(): Promise<string[]> {
  if (process.platform !== "darwin") return [];
  const links: string[] = [];
  app.on("open-url", (event, url) => {
    event.preventDefault();
    links.push(url);
  });
  await app.whenReady();
  // It stays for a moment to watch the installed version, which has its own icon there.
  app.dock?.hide();
  return links.slice(-1);
}

/** Said on stderr, which `ragon app` shows, and in a dialog for whoever clicked the icon. */
function refuse(error: unknown): void {
  const text = error instanceof Error ? error.message : String(error);
  console.error(`ragon-app: ${text}`);
  // `ragon app` has stopped watching when somebody closes the dialog; its log has the line.
  void app.whenReady().then(() => {
    dialog.showErrorBox(appConfig.productName, text);
    app.exit(1);
  });
}

/** What to start in place of this app: null for itself, undefined when nothing may start. */
function other(): string[] | null | undefined {
  try {
    return app.isPackaged ? installedVersion(process.execPath) : null;
  } catch (error) {
    refuse(error);
    return undefined;
  }
}

if (wantsVersion(process.argv.slice(1))) {
  // Written synchronously: app.exit does not wait for a pending stdout write.
  fs.writeSync(1, versionText(appConfig.productName, app.getVersion(), app.isPackaged ? process.resourcesPath : null));
  app.exit(0);
} else {
  const command = other();
  if (command) handOver(command);
  else if (command === null) start();
}
