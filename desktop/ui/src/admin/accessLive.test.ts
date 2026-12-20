// The browser pages of `ragon web` (/pair and /devices) run for real: a live `ragon web serve`
// in a throwaway home, the HTML and scripts it serves loaded into a DOM, and every effect read
// back through the server's own CLI (`ragon web devices`). No hand-written DOM objects or
// fetch callbacks: a changed element id, form field or route in the server breaks these.
// Needs a `ragon` binary: RAGON_BIN, else `ragon` on PATH. A release-gate run
// (RAGON_RELEASE_GATE=1) fails, not skips, when there is none.
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";

import { Window } from "happy-dom";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

function findRagon(): string | null {
  const configured = process.env.RAGON_BIN;
  if (configured) return fs.existsSync(configured) ? configured : null;
  for (const dir of (process.env.PATH ?? "").split(path.delimiter)) {
    const candidate = path.join(dir, process.platform === "win32" ? "ragon.exe" : "ragon");
    if (dir && fs.existsSync(candidate)) return candidate;
  }
  return null;
}

function hasRevokePage(version: string): boolean {
  const match = /(\d+)\.(\d+)\.(\d+)/.exec(version);
  if (!match) return false;
  const [major, minor, patch] = match.slice(1).map(Number);
  return major > 0 || minor > 9 || (minor === 9 && patch >= 11);
}

it.each([
  ["0.9.10", false],
  ["0.9.11", true],
  ["0.10.0", true],
  ["1.0.0", true],
] as const)("checks revoke page support for %s", (version, supported) => {
  expect(hasRevokePage(`ragon ${version}`)).toBe(supported);
});

const RAGON = findRagon();
if (!RAGON && process.env.RAGON_RELEASE_GATE === "1") {
  throw new Error("RAGON_RELEASE_GATE=1 but no ragon binary (RAGON_BIN or PATH)");
}

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const probe = net.createServer();
    probe.listen(0, "127.0.0.1", () => {
      const { port } = probe.address() as net.AddressInfo;
      probe.close(() => resolve(port));
    });
    probe.on("error", reject);
  });
}

let home = "";
let base = "";
let server: ChildProcess | null = null;

// Every ragon this test starts keeps its state (paired devices, codes) in the throwaway home.
function isolated(): NodeJS.ProcessEnv {
  return { ...process.env, HOME: home, USERPROFILE: home, CODEX_HOME: path.join(home, ".ragon") };
}

function cli(...args: string[]): string {
  return execFileSync(RAGON as string, args, { env: isolated(), encoding: "utf8", timeout: 30_000 });
}

function pairingCode(): string {
  const match = /Pairing code: (\d{4}) (\d{4})/.exec(cli("web", "pair"));
  if (!match) throw new Error("ragon web pair printed no code");
  return match[1] + match[2];
}

async function page(url: string, cookie: string): Promise<{ window: Window; script: string }> {
  const html = await (await fetch(base + url, { headers: { cookie } })).text();
  const window = new Window({ url: base + url, settings: { navigation: { disableMainFrameNavigation: true } } });
  window.document.documentElement.innerHTML = html;
  const src = /<script src="([^"]+)"/.exec(html)?.[1];
  if (!src) throw new Error(`${url} loads no script`);
  const response = await fetch(base + src, { headers: { cookie } });
  expect(response.status, src).toBe(200);
  const script = await response.text();
  // The page's own fetch goes to the live server, as a browser on that origin would.
  (window as unknown as { fetch: unknown }).fetch = (target: string, init: RequestInit = {}) =>
    fetch(new URL(target, base), { ...init, headers: { ...(init.headers as Record<string, string>), origin: base, cookie } });
  window.eval(script);
  return { window, script };
}

let ready = false;

async function until(check: () => boolean, what: string): Promise<void> {
  for (let i = 0; i < 200; i++) {
    if (what.startsWith("ragon web serve")) ready = await fetch(base + "/pair").then((r) => r.ok, () => false);
    if (check()) return;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`timed out waiting for ${what}`);
}

describe.skipIf(!RAGON)("ragon web /pair and /devices pages against a live server", () => {
  beforeAll(async () => {
    home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.homedir(), ".ragon-web-live-")));
    fs.mkdirSync(path.join(home, ".ragon"));
    const port = await freePort();
    base = `http://127.0.0.1:${port}`;
    server = spawn(RAGON as string, ["web", "serve", "--port", String(port)], { env: isolated(), stdio: ["ignore", "pipe", "pipe"] });
    let exited = false;
    server.on("exit", () => {
      exited = true;
    });
    await until(() => exited || ready, "ragon web serve to answer");
    expect(exited, "ragon web serve exited").toBe(false);
  }, 40_000);

  afterAll(() => {
    server?.kill();
    fs.rmSync(home, { recursive: true, force: true });
  });

  it("/pair.js: a wrong code is refused on the page, the right code pairs the device", async () => {
    const wrong = await page("/pair", "");
    const { document } = wrong.window;
    (document.getElementById("code") as unknown as { value: string }).value = "00000000";
    (document.querySelector('form[action="/pair"]') as unknown as { dispatchEvent(e: unknown): void }).dispatchEvent(new wrong.window.Event("submit", { cancelable: true }));
    const message = document.getElementById("message") as unknown as { hidden: boolean; textContent: string };
    await until(() => !message.hidden, "the refusal message");
    expect(message.textContent.length).toBeGreaterThan(10);
    expect(cli("web", "devices")).toContain("No paired devices");

    const right = await page("/pair", "");
    (right.window.document.getElementById("code") as unknown as { value: string }).value = pairingCode();
    (right.window.document.getElementById("name") as unknown as { value: string }).value = "live-page-phone";
    (right.window.document.querySelector('form[action="/pair"]') as unknown as { dispatchEvent(e: unknown): void }).dispatchEvent(new right.window.Event("submit", { cancelable: true }));
    await until(() => cli("web", "devices").includes("live-page-phone"), "the paired device in `ragon web devices`");
  }, 60_000);

  it("/devices.js: the revoke form of the real page ends the real pairing", async (context) => {
    // The scripted owner page ships from 0.9.11; an older installed ragon serves the plain page.
    if (!hasRevokePage(cli("--version")) && process.env.RAGON_RELEASE_GATE !== "1") context.skip();
    if (!cli("web", "devices").includes("live-page-phone")) {
      // Run alone: pair one device by the same page first.
      const first = await page("/pair", "");
      (first.window.document.getElementById("code") as unknown as { value: string }).value = pairingCode();
      (first.window.document.getElementById("name") as unknown as { value: string }).value = "live-page-phone";
      (first.window.document.querySelector('form[action="/pair"]') as unknown as { dispatchEvent(e: unknown): void }).dispatchEvent(new first.window.Event("submit", { cancelable: true }));
      await until(() => cli("web", "devices").includes("live-page-phone"), "the paired device");
    }
    const login = await fetch(cli("web", "open", "--print-url").trim(), { redirect: "manual" });
    const cookie = (login.headers.getSetCookie?.() ?? []).map((c) => c.split(";")[0]).join("; ");
    expect(cookie).not.toBe("");
    const owner = await page("/devices", cookie);
    const form = owner.window.document.querySelector('form[action="/devices/revoke"]');
    expect(form, "the devices page offers a revoke form").not.toBeNull();
    (form as unknown as { dispatchEvent(e: unknown): void }).dispatchEvent(new owner.window.Event("submit", { cancelable: true, bubbles: true }));
    await until(() => cli("web", "devices").includes("No paired devices"), "the revoked device to disappear");
  }, 60_000);
});
