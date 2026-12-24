// Launch from the OS menu, against the shipped .deb. The package is unpacked (`dpkg -x`), its
// `.desktop` entry is read, and the entry's own `Exec` line is run the way a desktop menu runs it
// (the command, `%U` left empty), with the package's `usr/bin` first on PATH. The app that starts is
// the packaged one, reached over its debug port, and its window must load. The entry must also claim
// the `ragon://` scheme (`MimeType`), or the OS never hands the app a link. No stand-in.
// Skipped unless RAGON_E2E_DEB names a built .deb (`npx electron-forge make --skip-package`; the
// desktop-real-node workflow and the release check set it). RAGON_E2E_NO_SANDBOX=1 adds --no-sandbox
// for a runner whose unpacked chrome-sandbox is not setuid root.
//   RAGON_E2E_DEB=out/make/deb/x64/ragon_<v>_amd64.deb npm run e2e -- os-menu
import { chromium, expect, test } from "@playwright/test";
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { appWindow, devtoolsEndpoint, stopApp } from "./debug-port";
import { homeEnv } from "./node-bin";

const deb = process.env.RAGON_E2E_DEB ?? "";
test.skip(process.platform !== "linux" || !deb || !fs.existsSync(deb), "needs RAGON_E2E_DEB (a built .deb) on Linux");

/** The `[Desktop Entry]` keys of the package's one menu entry. */
export function desktopEntry(text: string): Record<string, string> {
  const entry: Record<string, string> = {};
  for (const line of text.split(/\r?\n/)) {
    const m = /^([A-Za-z-]+)=(.*)$/.exec(line);
    if (m && !(m[1] in entry)) entry[m[1]] = m[2];
  }
  return entry;
}

test("OS menu: the .deb's menu entry claims ragon:// and its Exec line starts a window", async () => {
  test.setTimeout(180_000);
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-deb-"));
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-menu-home-"));
  let child: ReturnType<typeof spawn> | null = null;
  try {
    execFileSync("dpkg", ["-x", path.resolve(deb), root], { timeout: 120_000 });
    const apps = path.join(root, "usr", "share", "applications");
    const files = fs.readdirSync(apps).filter((f) => f.endsWith(".desktop"));
    expect(files, "the package installs one menu entry").toHaveLength(1);
    const entry = desktopEntry(fs.readFileSync(path.join(apps, files[0]), "utf8"));
    expect(entry.Type).toBe("Application");
    expect(entry.Name).toBe("Ragon");
    expect(entry.MimeType ?? "", "the entry claims the app's link scheme").toContain("x-scheme-handler/ragon");
    // What a menu runs: the Exec line with its field codes (%U, %f ...) dropped.
    const words = entry.Exec.split(/\s+/).filter((w) => w && !/^%[A-Za-z]$/.test(w));
    expect(fs.existsSync(path.join(root, "usr", "bin", words[0])), `Exec's ${words[0]} is in the package's usr/bin`).toBe(true);
    const flags = ["--remote-debugging-port=0", ...(process.env.RAGON_E2E_NO_SANDBOX === "1" ? ["--no-sandbox"] : [])];
    child = spawn(words[0], [...words.slice(1), ...flags], {
      env: {
        ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), XDG_CONFIG_HOME: path.join(home, ".config"),
        PATH: `${path.join(root, "usr", "bin")}${path.delimiter}${process.env.PATH ?? ""}`,
      },
      stdio: ["ignore", "ignore", "pipe"],
    });
    const browser = await chromium.connectOverCDP(await devtoolsEndpoint(child, home, 90_000));
    const page = await appWindow(browser, 90_000);
    await expect(page.locator("#root")).not.toBeEmpty({ timeout: 60_000 });
    await browser.close();
  } finally {
    if (child) await stopApp(child);
    fs.rmSync(root, { recursive: true, force: true });
    fs.rmSync(home, { recursive: true, force: true });
  }
});
