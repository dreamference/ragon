// Tracker #6908: the PACKAGED app of the last release, signed in and in use, becomes the next one by the real
// `ragon update`, and the person goes on where they were. The release is signed and served on loopback, which
// only a launcher built with the `standin-release` feature takes; the node's gate and accounts are the real
// ones (real-accounts-gate.py) and only the model behind them is a stand-in.
// Linux only, and the whole run needs its own process namespace: `ragon update` asks for any `Ragon`.
//   RAGON_UPGRADE_E2E_KIT=<folder with the packaged apps `old` and `new`> (runs/6908.sh builds them)
//   RAGON_E2E_ACCOUNTS_PYTHON=<python with this checkout installed> npm run e2e -- app-upgrade
import { expect, test } from "@playwright/test";
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { gzipSync } from "node:zlib";
import { activePortFiles, answerFirstPrimary, appVersionLine, closeDriven, expectSignedInAs, launchInHome, stopApp, type DrivenApp } from "./debug-port";
import { homeEnv } from "./node-bin";
import { appEnv, welcomed } from "./real-app-session";
import { startStub, type Stub } from "./real-stub";

const kit = process.env.RAGON_UPGRADE_E2E_KIT ?? "";
test.skip(process.platform !== "linux" || !kit, "needs RAGON_UPGRADE_E2E_KIT (the packaged apps of two versions) on Linux");

const TRIPLE = `${process.arch === "arm64" ? "aarch64" : "x86_64"}-unknown-linux-gnu`;
const DEB_ARCH = process.arch === "arm64" ? "arm64" : "amd64";
const HELPER = "codex-code-mode-host";

let home = "";
let app: DrivenApp | null = null;
let stub: Stub | null = null;
let service: ChildProcess | null = null;
let releases: http.Server | null = null;

test.beforeEach(() => {
  home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-upgrade-"));
});
test.afterEach(async () => {
  await closeDriven(app);
  app = null;
  await stub?.close();
  releases?.closeAllConnections();
  releases?.close();
  if (service && service.exitCode === null) {
    const ended = new Promise((resolve) => service!.once("exit", resolve));
    service.kill();
    await ended;
  }
  fs.rmSync(home, { recursive: true, force: true });
});

const copyTree = (from: string, to: string) => fs.cpSync(from, to, { recursive: true, verbatimSymlinks: true });
const sha256 = (file: string) => createHash("sha256").update(fs.readFileSync(file)).digest("hex");
const versionOf = (exe: string) => appVersionLine(exe).replace(/^Ragon /, "").split(" ")[0];

/** Makes the signed release `version` of the packaged app `built` in `dir`; returns the key file to trust. */
function makeRelease(dir: string, work: string, built: string, version: string): string {
  const sumLine = (name: string) => `${sha256(path.join(dir, name))}  ${name}\n`;
  const programs = ["ragon", HELPER].map((name) => {
    const asset = `${name}-${TRIPLE}.gz`;
    fs.writeFileSync(path.join(dir, asset), gzipSync(fs.readFileSync(path.join(built, "resources", name)), { level: 1 }));
    return asset;
  });
  const sums = `ragon-${TRIPLE}.sha256sums`;
  fs.writeFileSync(path.join(dir, sums), programs.map(sumLine).join(""));

  const root = path.join(work, "deb");
  fs.mkdirSync(path.join(root, "DEBIAN"), { recursive: true, mode: 0o755 });
  copyTree(built, path.join(root, "usr", "lib", "ragon"));
  fs.writeFileSync(path.join(root, "DEBIAN", "control"), [
    "Package: ragon", `Version: ${version}`, "Section: devel", "Priority: optional", `Architecture: ${DEB_ARCH}`,
    "Maintainer: synthetic <synthetic@example.invalid>", "Description: test release", "",
  ].join("\n"));
  const deb = `ragon_${version}_${DEB_ARCH}.deb`;
  execFileSync("dpkg-deb", ["--root-owner-group", "-Zgzip", "-z1", "-b", root, path.join(dir, deb)], { stdio: "ignore" });
  fs.rmSync(root, { recursive: true, force: true });

  fs.writeFileSync(path.join(dir, "SHA256SUMS"), [...programs, sums, deb].map(sumLine).join(""));
  const key = path.join(work, "release-key");
  execFileSync("ssh-keygen", ["-q", "-t", "ed25519", "-N", "", "-C", "synthetic-release", "-f", key]);
  execFileSync("ssh-keygen", ["-q", "-Y", "sign", "-n", "ragon-release", "-f", key, path.join(dir, "SHA256SUMS")], { stdio: "ignore" });
  return `${key}.pub`;
}

/** GitHub's release API for the one release in `dir`. */
async function serveRelease(dir: string, version: string): Promise<string> {
  const names = fs.readdirSync(dir);
  releases = http.createServer((request, response) => {
    const url = request.url ?? "";
    const asset = names.find((name) => url === `/assets/${name}`);
    if (url.endsWith("/releases/latest")) {
      response.setHeader("Content-Type", "application/json");
      response.end(JSON.stringify({
        tag_name: `v${version}`, draft: false, prerelease: false, assets: names.map((name) => ({ name, url: `${api}assets/${name}` })),
      }));
    } else if (asset) {
      response.setHeader("Content-Length", fs.statSync(path.join(dir, asset)).size);
      fs.createReadStream(path.join(dir, asset)).pipe(response);
    } else {
      response.writeHead(404).end("{}");
    }
  });
  await new Promise<void>((resolve) => releases!.listen(0, "127.0.0.1", resolve));
  const api = `http://127.0.0.1:${(releases.address() as AddressInfo).port}/`;
  return api;
}

/** The node's real gate and accounts in front of the stand-in model; its secrets are in `creds`. */
async function startNode(creds: string): Promise<string> {
  const python = process.env.RAGON_E2E_ACCOUNTS_PYTHON;
  if (!python) throw new Error("RAGON_E2E_ACCOUNTS_PYTHON is not set: a python with this checkout installed");
  stub = await startStub("pong");
  const nodeHome = path.join(home, "node");
  fs.mkdirSync(nodeHome);
  fs.mkdirSync(creds, { mode: 0o700 });
  const started = spawn(python, [path.join(__dirname, "real-accounts-gate.py"), new URL(stub.url).port, creds],
    { env: { ...process.env, ...homeEnv(nodeHome) }, stdio: ["ignore", "pipe", "inherit"] });
  service = started;
  const line = await new Promise<string>((resolve, reject) => {
    started.once("error", reject);
    started.once("exit", (code) => reject(new Error(`the accounts service exited (${code})`)));
    readline.createInterface({ input: started.stdout! }).once("line", resolve);
  });
  return line.replace(/^GATE /, "");
}

async function ask(page: DrivenApp["page"], answers: number): Promise<void> {
  const before = stub!.requests.length;
  await page.locator(".composer textarea").fill("ping");
  await page.keyboard.press("Enter");
  await expect(page.getByText("pong", { exact: true })).toHaveCount(answers, { timeout: 120_000 });
  expect(stub!.requests.length, "the model was asked").toBeGreaterThan(before);
}

test("ragon update turns the signed-in packaged app into the next release", async () => {
  test.setTimeout(900_000);
  const person = path.join(home, "person");
  const ragonDir = path.join(person, ".local", "share", "dreamference", "ragon");
  const launcher = path.join(ragonDir, "bin", "ragon");
  const installed = path.join(person, ".local", "share", "dreamference", "app");
  const exe = path.join(installed, "Ragon");
  const record = path.join(ragonDir, "desktop-app");

  // The last release as install.sh leaves it: the launcher, its helper, the app and the record of it.
  copyTree(path.join(kit, "old"), installed);
  fs.mkdirSync(path.dirname(launcher), { recursive: true });
  for (const name of ["ragon", HELPER]) fs.copyFileSync(path.join(installed, "resources", name), path.join(ragonDir, "bin", name));
  const before = versionOf(exe);
  const next = versionOf(path.join(kit, "new", "Ragon"));
  expect(before).not.toBe(next);
  fs.writeFileSync(record, `path=${installed}\nversion=v${before}\n`);
  welcomed(person);
  fs.writeFileSync(path.join(person, ".ragon", "config.toml"), "[features]\ndesktop_update_notice = true\n");

  const assets = path.join(home, "release");
  const work = path.join(home, "work");
  fs.mkdirSync(assets);
  fs.mkdirSync(work);
  const keys = makeRelease(assets, work, path.join(kit, "new"), next);
  const api = await serveRelease(assets, next);

  /** `ragon update`, as typed in this person's terminal. */
  const update = () => new Promise<{ code: number | null; said: string }>((resolve, reject) => {
    const child = spawn(launcher, ["update"], {
      env: {
        HOME: person, CODEX_HOME: path.join(person, ".ragon"), XDG_CONFIG_HOME: path.join(person, ".config"), TMPDIR: work,
        PATH: "/usr/bin:/bin", RAGON_STANDIN_RELEASE_API: api, RAGON_STANDIN_RELEASE_KEYS: keys,
      },
      stdio: ["ignore", "pipe", "pipe"],
    });
    let said = "";
    for (const stream of [child.stdout, child.stderr]) stream.on("data", (chunk: Buffer) => { said += chunk.toString("utf8"); });
    child.once("error", reject);
    child.once("close", (code) => resolve({ code, said }));
  });

  const creds = path.join(home, "creds");
  const url = await startNode(creds);
  const user = fs.readFileSync(path.join(creds, "user-user"), "utf8").trim();
  app = await launchInHome(exe, appEnv(url), person, 90_000);
  let { page } = app;
  const banner = () => page.locator(".notice[role=status]").filter({ hasText: "ragon update" });
  await answerFirstPrimary(page);
  await page.locator(".account-gate #account-username").fill(user);
  await page.locator(".account-gate #account-password").fill(fs.readFileSync(path.join(creds, "user-pass"), "utf8").trim());
  await page.locator(".account-gate button[type=submit]").click();
  await expectSignedInAs(page, user);
  await expect(banner()).toContainText(next, { timeout: 60_000 });
  await ask(page, 1);

  // While the app is open only the command line moves, and it says so.
  const open = await update();
  expect(open.code, open.said).toBe(0);
  expect(open.said).toContain("The desktop app is running, so it was not updated");
  expect(versionOf(exe)).toBe(before);
  expect(fs.readFileSync(record, "utf8")).toContain(`version=v${before}\n`);
  expect(execFileSync(launcher, ["--version"], { encoding: "utf8", env: { HOME: person, PATH: "/usr/bin:/bin" } })).toContain(next);

  // The app is quit and the command given again, as that line asks.
  await stopApp(app.child);
  await app.browser.close().catch(() => undefined);
  app = null;
  const codexHome = path.join(person, ".ragon");
  const nodes = path.join(codexHome, "nodes");
  const pins = fs.readdirSync(nodes, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => path.join(nodes, entry.name, "ca.pem"))
    .filter((pin) => fs.existsSync(pin));
  expect(pins, "the scratch profile has a primary CA pin").toHaveLength(1);
  const auth = path.join(codexHome, "auth.json");
  const pinBefore = sha256(pins[0]);
  const authBefore = sha256(auth);

  const closed = await update();
  expect(closed.code, closed.said).toBe(0);
  expect(sha256(pins[0]) === pinBefore, "the update preserves the primary CA pin").toBe(true);
  expect(sha256(auth) === authBefore, "the update preserves the stored sign-in").toBe(true);
  expect(versionOf(exe), closed.said).toBe(next);
  expect(fs.readFileSync(record, "utf8")).toContain(`version=v${next}\n`);
  for (const name of ["ragon", HELPER, "app.asar"]) {
    expect(sha256(path.join(installed, "resources", name)), `${name} is the release's`).toBe(sha256(path.join(kit, "new", "resources", name)));
  }

  // The same person starts it again: signed in, nothing asked, no banner, and the model answers.
  for (const file of activePortFiles(person)) fs.rmSync(file, { force: true });
  app = await launchInHome(exe, appEnv(url), person, 90_000);
  ({ page } = app);
  expect(fs.readlinkSync(`/proc/${app.child.pid}/exe`)).toBe(fs.realpathSync(exe));
  await expect(page.locator(".composer textarea")).toBeVisible({ timeout: 90_000 });
  await expectSignedInAs(page, user);
  await ask(page, 1);
  await expect(banner()).toHaveCount(0);
});
