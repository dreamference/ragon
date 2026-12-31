// Driving the PACKAGED app through its debug port (bar W19, owner answer Q70: no person, no screen
// capture), on Windows, macOS and Linux alike. The packaged app's fuses turn off Node's inspector,
// so Playwright's `_electron.launch` cannot drive it: the app starts with Chromium's
// `--remote-debugging-port=0` and its window is reached over the DevTools protocol
// (`chromium.connectOverCDP`). The endpoint comes from the line Chromium prints on stderr, or, when
// a GUI build prints nothing there (Windows), from the `DevToolsActivePort` file Chromium writes in
// the app's profile. The profile is a fresh scratch home (`homeEnv`: HOME, and on Windows
// USERPROFILE, APPDATA and LOCALAPPDATA), so the client is no node and remembers none.
import { chromium, expect, type Browser, type Page } from "@playwright/test";
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import appConfig from "../app.json";
import { dataFolder } from "../src/data-folder";
import { homeEnv } from "./node-bin";

/** Where each platform's installer puts the packaged app, for a user install (Linux: `ragon-app` on PATH). */
export function installedAppCandidates(platform: NodeJS.Platform = process.platform, env: NodeJS.ProcessEnv = process.env): string[] {
  if (platform === "win32") {
    const local = env.LOCALAPPDATA ?? path.join(env.USERPROFILE ?? os.homedir(), "AppData", "Local");
    // install.ps1 runs the NSIS installer with /D=%LOCALAPPDATA%\\Programs\\Ragon\\App.
    return [path.win32.join(local, "Programs", "Ragon", "App", "Ragon.exe")];
  }
  if (platform === "darwin") {
    return ["/Applications/Ragon.app/Contents/MacOS/Ragon", path.posix.join(env.HOME ?? os.homedir(), "Applications", "Ragon.app", "Contents", "MacOS", "Ragon")];
  }
  return [];
}

/** The first directory on PATH holding `name` (no shell: Windows has no `sh`). */
function onPath(name: string): string | null {
  const exts = process.platform === "win32" ? (process.env.PATHEXT ?? ".EXE").split(";") : [""];
  for (const dir of (process.env.PATH ?? "").split(path.delimiter).filter(Boolean)) {
    for (const ext of exts) {
      const candidate = path.join(dir, name + ext.toLowerCase());
      if (fs.existsSync(candidate)) return candidate;
    }
  }
  return null;
}

/** The packaged executable: RAGON_GATE_APP, else the installed app (`ragon-app` on Linux). */
export function packagedApp(): string {
  const named = process.env.RAGON_GATE_APP;
  if (named) return named;
  const found = installedAppCandidates().find((candidate) => fs.existsSync(candidate)) ?? onPath("ragon-app");
  if (!found) throw new Error("no packaged Ragon app found: set RAGON_GATE_APP to its executable");
  return fs.realpathSync(found);
}

/** The endpoint a `DevToolsActivePort` file names (port on its first line, path on its second). */
export function endpointFromActivePort(text: string): string | null {
  const [port, wsPath] = text.split(/\r?\n/);
  if (!/^\d+$/.test(port ?? "") || !wsPath?.startsWith("/devtools/browser/")) return null;
  return `ws://127.0.0.1:${port}${wsPath}`;
}

/** Every `DevToolsActivePort` below `root` (the scratch profile), newest first. */
export function activePortFiles(root: string): string[] {
  const found: { file: string; at: number }[] = [];
  const walk = (dir: string, depth: number) => {
    if (depth > 6) return;
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full, depth + 1);
      else if (entry.name === "DevToolsActivePort") found.push({ file: full, at: fs.statSync(full).mtimeMs });
    }
  };
  walk(root, 0);
  return found.sort((a, b) => b.at - a.at).map((f) => f.file);
}

/** Waits for the app's DevTools endpoint: Chromium's stderr line, or its file in `profile`. */
export function devtoolsEndpoint(child: ChildProcess, profile: string, ms: number): Promise<string> {
  return new Promise((resolve, reject) => {
    let seen = "";
    let done = false;
    const finish = (error: Error | null, endpoint?: string) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      clearInterval(poll);
      if (error) reject(error);
      else resolve(endpoint!);
    };
    const timer = setTimeout(() => finish(new Error("the app named no DevTools endpoint (stderr or DevToolsActivePort)")), ms);
    const poll = setInterval(() => {
      for (const file of activePortFiles(profile)) {
        const endpoint = endpointFromActivePort(fs.readFileSync(file, "utf8"));
        if (endpoint) return finish(null, endpoint);
      }
    }, 250);
    child.stderr?.on("data", (chunk: Buffer) => {
      seen = (seen + chunk.toString("utf8")).slice(-8192);
      const match = /DevTools listening on (ws:\/\/\S+)/.exec(seen);
      if (match) finish(null, match[1]);
    });
    child.once("exit", (code) => finish(new Error(`the app exited (${code}) before its DevTools endpoint listened`)));
  });
}

/** The app window (app://-/index.html): already open, or the next page that is it. */
export async function appWindow(browser: Browser, ms: number): Promise<Page> {
  const isApp = (page: Page) => page.url().startsWith("app://-/");
  const context = browser.contexts()[0];
  if (!context) throw new Error("the app has no browser context");
  const page = context.pages().find(isApp) ?? context.pages()[0] ?? (await context.waitForEvent("page", { timeout: ms }));
  // A window may open on about:blank before it loads the app's page.
  await page.waitForURL(/^app:\/\/-\//, { timeout: ms });
  return page;
}

/** The first line with text in what `--version` printed (on Windows an empty line comes before it); throws when there is none. */
export function versionLine(output: string): string {
  const line = output.split(/\r?\n/).map((text) => text.trim()).find((text) => text !== "");
  if (line === undefined) throw new Error(`the app printed no version: ${JSON.stringify(output)}`);
  return line;
}

/** The app's own `--version` line (`Ragon <version>`, what the About panel shows). */
export function appVersionLine(exe: string): string {
  return versionLine(execFileSync(exe, ["--version"], { encoding: "utf8", timeout: 30_000 }));
}

/**
 * The version lines right for an app of release `version`: that very text, and for a build whose shown version
 * ends in its commit (`0.9.12+g` and 12 hex digits) also the text without it. Bug #6639, known in 0.9.12:
 * `--version` prints the number in the app's own metadata, not the shown one that About has.
 */
export function rightVersionLines(version: string): string[] {
  return [`Ragon ${version}`, `Ragon ${version.replace(/\+g[0-9a-f]{12}$/, "")}`];
}

export interface DrivenApp {
  child: ChildProcess;
  browser: Browser;
  page: Page;
  home: string;
}

/** Starts `exe` on a fresh scratch profile with its debug port open and connects to its window. */
export async function launchOverCdp(exe: string, extraEnv: NodeJS.ProcessEnv, ms = 60_000, prepare?: (home: string) => void, args?: (home: string) => string[]): Promise<DrivenApp> {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-debug-port-"));
  try {
    prepare?.(home);
    // CODEX_HOME names this folder: `ragon` refuses one that is not there, and then the app has no account state to show.
    fs.mkdirSync(path.join(home, ".ragon"), { recursive: true });
    return await launchInHome(exe, extraEnv, home, ms, args?.(home));
  } catch (error) {
    fs.rmSync(home, { recursive: true, force: true });
    throw error;
  }
}

/** The launcher bundled with a packaged executable. */
export function bundledRagon(executable: string, platform: NodeJS.Platform = process.platform): string {
  const dir = path.dirname(executable);
  const resources = platform === "darwin" ? path.join(dir, "..", "Resources") : path.join(dir, "resources");
  return path.join(resources, platform === "win32" ? "ragon.exe" : "ragon");
}

/**
 * For `prepare`: makes `primary` (a name or an address) the scratch profile's primary, as a person who reads
 * its name and fingerprint and says yes, so the app starts at that machine and asks nothing about it. The
 * launcher answers a refusal in its JSON line and still exits 0.
 */
export function confirmPrimary(exe: string, primary: string, home: string, extraEnv: NodeJS.ProcessEnv = {}, run: typeof execFileSync = execFileSync): void {
  confirmed(exe, primary, home, null, extraEnv, run);
}

/** A sign-in at `primary` made in a terminal beside the running app; the password goes over stdin only. */
export function terminalSignIn(exe: string, primary: string, home: string, username: string, password: string, run: typeof execFileSync = execFileSync): void {
  confirmed(exe, primary, home, { mode: "signIn", username, password }, {}, run);
}

/** `ragon ...` as typed in a terminal of the scratch profile; `input` is its stdin. Returns what it printed. */
export function terminalRagon(exe: string, home: string, args: string[], input: string | null = null, extraEnv: NodeJS.ProcessEnv = {}, run: typeof execFileSync = execFileSync): string {
  const codex = path.join(home, ".ragon");
  fs.mkdirSync(codex, { recursive: true });
  const env: NodeJS.ProcessEnv = { ...process.env, ...homeEnv(home), CODEX_HOME: codex, XDG_CONFIG_HOME: path.join(home, ".config"), ...extraEnv };
  return String(run(bundledRagon(exe), args, { env, encoding: "utf8", timeout: 60_000, ...(input === null ? { stdio: ["ignore", "pipe", "ignore"] } : { input, stdio: ["pipe", "pipe", "ignore"] }) }));
}

/** Looks at `primary`, then says yes to the fingerprint it showed: with `form` as a sign-in, else as its confirmation alone. */
function confirmed(exe: string, primary: string, home: string, form: object | null, extraEnv?: NodeJS.ProcessEnv, run?: typeof execFileSync): void {
  const login = (more: string[], input: string | null = null) => {
    const said = terminalRagon(exe, home, ["login", "--primary", primary, ...more, "--json"], input, extraEnv, run);
    return JSON.parse(said.trim().split("\n").at(-1) ?? "") as Record<string, unknown>;
  };
  const look = login(["--look"]);
  if (look.error || typeof look.certificate !== "string") throw new Error(`${primary} was not found: ${String(look.error ?? "it shows no identity")}`);
  const done = login(["--fingerprint", look.certificate, ...(form ? ["--form-stdin"] : [])], form ? `${JSON.stringify(form)}\n` : null);
  if (done.ok !== true) throw new Error(`${primary} was not confirmed: ${String(done.message ?? "no reason given")}`);
}

/** `prepare` for a profile that has seen the first-run page: it has its own specs and would cover the sidebar. */
export function welcomed(home: string): void {
  const data = dataFolder(process.platform, homeEnv(home), appConfig.identifier);
  if (!data) throw new Error("could not locate the app's scratch profile");
  fs.mkdirSync(data, { recursive: true });
  fs.writeFileSync(path.join(data, "prefs.json"), JSON.stringify({ welcomed: true }));
}

/** The window asks whether the primary it found is the user's own, by its fingerprint; the yes brings the sign-in form. */
export async function answerFirstPrimary(page: Page): Promise<void> {
  const gate = page.locator(".account-gate");
  await expect(gate.locator(".primary-print")).toBeVisible({ timeout: 90_000 });
  await expect(gate.locator("#account-username")).toHaveCount(0);
  await gate.getByRole("button", { name: "Continue", exact: true }).click();
  await expect(gate.locator("#account-username")).toBeVisible({ timeout: 90_000 });
}

/** Signed in as `user`: the sign-in face is gone and the sidebar's Account menu names them; the menu is closed again. */
export async function expectSignedInAs(page: Page, user: string): Promise<void> {
  await expect(page.locator(".account-gate")).toHaveCount(0, { timeout: 60_000 });
  await page.getByRole("button", { name: "Account", exact: true }).click();
  const menu = page.getByRole("menu", { name: "Account", exact: true });
  await expect(menu.locator(".account-name")).toHaveText(user, { timeout: 60_000 });
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
}

/** Relaunch the packaged process with its original scratch profile and sign-in state. */
export async function restartDriven(app: DrivenApp, exe: string, extraEnv: NodeJS.ProcessEnv): Promise<DrivenApp> {
  await stopApp(app.child);
  await app.browser.close().catch(() => undefined);
  for (const file of activePortFiles(app.home)) fs.rmSync(file, { force: true });
  return launchInHome(exe, extraEnv, app.home, 60_000);
}

/** Starts the packaged app on a profile that is already there (an earlier run's endpoint files removed by the caller). */
export async function launchInHome(exe: string, extraEnv: NodeJS.ProcessEnv, home: string, ms: number, args: string[] = []): Promise<DrivenApp> {
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ...homeEnv(home),
    CODEX_HOME: path.join(home, ".ragon"),
    XDG_CONFIG_HOME: path.join(home, ".config"),
    LANG: "en_US.UTF-8",
    LANGUAGE: "en",
    ...extraEnv,
  };
  // The gate's secrets folder is the harness's, never the app's.
  delete env.RAGON_GATE_E7_DIR;
  delete env.RAGON_GATE_ADMIN_DIR;
  // RAGON_E2E_APP_ARGS: extra command-line flags for a box with no display or no usable sandbox helper
  // (`--ozone-platform=headless --no-sandbox`); the release gate sets none.
  const extraArgs = (process.env.RAGON_E2E_APP_ARGS ?? "").split(/\s+/).filter(Boolean);
  const child = spawn(exe, ["--remote-debugging-port=0", ...extraArgs, ...args], { env, stdio: ["ignore", "ignore", "pipe"] });
  try {
    const browser = await chromium.connectOverCDP(await devtoolsEndpoint(child, home, ms));
    return { child, browser, page: await appWindow(browser, ms), home };
  } catch (error) {
    await stopApp(child);
    throw error;
  }
}

/** Ends the app by its pid: on Windows its whole process tree (`taskkill /T`), elsewhere SIGTERM
 * and SIGKILL after five seconds. */
export async function stopApp(child: ChildProcess): Promise<void> {
  if (child.exitCode !== null || child.signalCode !== null || child.pid === undefined) return;
  const exited = new Promise((resolve) => child.once("exit", resolve));
  if (process.platform === "win32") {
    try {
      execFileSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" });
    } catch {
      // Already gone.
    }
  } else {
    child.kill("SIGTERM");
  }
  const timer = setTimeout(() => child.kill("SIGKILL"), 5_000);
  await exited;
  clearTimeout(timer);
}

/** Closes the connection and the app and removes the scratch profile. */
export async function closeDriven(app: DrivenApp | null): Promise<void> {
  if (!app) return;
  // The process first: closing the connection to a running app can take 30 seconds.
  await stopApp(app.child);
  await app.browser.close().catch(() => undefined);
  // The app's own server may write a last file into the profile just after the app is gone.
  fs.rmSync(app.home, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
}

/** A folder holding `user` and `pass` (the password read from the file, never printed). */
export function credentials(dir: string): { user: string; password: string } {
  return {
    user: fs.readFileSync(path.join(dir, "user"), "utf8").trim(),
    password: fs.readFileSync(path.join(dir, "pass"), "utf8").replace(/\r?\n$/, ""),
  };
}

/** One checked statement for the machine-readable result. */
/**
 * Why a Nodes row's model cell does not show `model` served (null when it does). The cell is
 * SettingsDialog's: `<model>[ (N tokens)][ · not a coding model][ · Ragon <version>]` while the node
 * serves, and the node's state instead of the model (`loading`, `stopped`, `not answering`) while it
 * serves none, so a loading or stopped node with the right version never passes.
 */
export function servingProblem(cell: string, model: string, nodeVersion = ""): string | null {
  if (!model) return "no expected model was given (RAGON_GATE_NODE_MODEL)";
  const text = cell.replace(/\s+/g, " ").trim();
  const parts = text.split(" · ");
  const shown = parts[0].replace(/ \([\d,. ]+ tokens\)$/, "");
  if (shown !== model) return `the node shows "${text}", not ${model} served`;
  if (nodeVersion && !parts.includes(`Ragon ${nodeVersion}`)) return `the node does not report Ragon ${nodeVersion}: "${text}"`;
  return null;
}

/**
 * Why a Nodes row's first cell does not name `node` as the node in use (null when it does). The cell
 * is SettingsDialog's: the node's label, then ` · in use` on the row in use. The label must be `node`
 * exactly: node-10 in use is not node-1, though its name contains it.
 */
export function inUseNodeProblem(cell: string, node: string): string | null {
  if (!node) return "no node name was given (RAGON_GATE_NODE)";
  const text = cell.replace(/\s+/g, " ").trim();
  if (text === `${node} · in use`) return null;
  if (!text.endsWith(" · in use")) return `the row "${text}" is not the node in use`;
  return `the node in use is "${text.slice(0, -" · in use".length)}", not ${node}`;
}

/** The W19 row's node check on Settings › Connections: one row in use, labelled `node` exactly. */
export async function nodesTableInUseProblem(page: Page, node: string): Promise<string | null> {
  const rows = page.getByRole("table", { name: "Nodes" }).locator("tr.node.in-use");
  const count = await rows.count();
  if (count !== 1) return `${count} rows of the Nodes table are in use`;
  return inUseNodeProblem(await rows.locator("td").first().innerText(), node);
}

export interface Assertion {
  name: string;
  ok: boolean;
  detail?: string;
}

/** Writes the run's result as JSON (RAGON_GATE_RESULT): the build, the platform, every assertion. */
export function writeResult(file: string | undefined, build: { version: string; exe: string; node: string }, assertions: Assertion[]): void {
  if (!file) return;
  const result = {
    schema: 1,
    at: new Date().toISOString(),
    platform: process.platform,
    arch: process.arch,
    version: build.version,
    app: path.basename(build.exe),
    node: build.node,
    ok: assertions.length > 0 && assertions.every((a) => a.ok),
    assertions,
  };
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, JSON.stringify(result, null, 2) + "\n");
}
