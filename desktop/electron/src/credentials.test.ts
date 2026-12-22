// AdminSession obtains the web grant in main after app-server sign-in. Check the preload
// and renderer sources and the packaged bundles for credentials and login code.
import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";

const ROOT = path.join(__dirname, "..");
const UI_SRC = path.join(ROOT, "..", "ui", "src");
const PRELOAD_BUNDLE = path.join(ROOT, ".vite", "build", "preload.cjs");
const MAIN_BUNDLE = path.join(ROOT, ".vite", "build", "early-bootstrap.cjs");
const RENDERER_BUNDLE = path.join(ROOT, ".vite", "renderer", "main_window");

// What a credential, or the code that handles one, would leave in a bundle: the file it lives in,
// the login endpoint, the session cookie, and the defaults the web UI had before the per-install
// password (none of which may come back).
const FORBIDDEN = [
  "chat-admin.json",
  "/api/auth/login",
  "fastapiusersauth",
  "admin@dreamference.dev",
  "__RAGON_PASSWORD__",
  'password=dreamference',
  '"dreamference"',
];

function filesUnder(dir: string): string[] {
  if (!fs.existsSync(dir)) return [];
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) return filesUnder(full);
    return /\.(js|mjs|cjs|ts|tsx|html|css|json|map)$/.test(entry.name) ? [full] : [];
  });
}

// The login route is public policy data (`signInPath`): the renderer bundles it with the web policy, and
// main uses it to sign in. Only the preload must stay free of it; every credential marker stays forbidden.
const PUBLIC_POLICY = "/api/auth/login";

function offenders(files: string[], allowPublicPolicy: string[] = []): string[] {
  return files.flatMap((file) => {
    const text = fs.readFileSync(file, "utf8");
    return FORBIDDEN.filter((needle) => !(needle === PUBLIC_POLICY && allowPublicPolicy.includes(file)) && text.includes(needle)).map((needle) => `${path.relative(ROOT, file)}: ${needle}`);
  });
}

describe("credentials stay in the main process", () => {
  it("are not in the preload's sources or Work's page", () => {
    const preloadSources = ["preload.ts", "api.ts", "theme.ts"].map((name) => path.join(ROOT, "src", name));
    expect(offenders([...preloadSources, ...filesUnder(UI_SRC)])).toEqual([]);
    // The preload imports nothing but the message shapes and the theme's argument (theme.ts, which imports nothing).
    const preload = fs.readFileSync(path.join(ROOT, "src", "preload.ts"), "utf8");
    const imports = [...preload.matchAll(/from "([^"]+)"/g)].map((match) => match[1]);
    expect(imports.sort()).toEqual(["./api", "./theme", "electron"]);
    expect(fs.readFileSync(path.join(ROOT, "src", "theme.ts"), "utf8")).not.toMatch(/^import /m);
  });
});

// The built bundles exist only after `npm run package`/`make`, so `npm test` leaves this out (a skipped
// test reads as green) and `npm run test:bundles` (vitest.bundles.config.ts, RAGON_TEST_BUNDLES=1)
// runs it after the build: there a missing bundle FAILS, it never skips.
describe.skipIf(process.env.RAGON_TEST_BUNDLES !== "1")("credentials stay out of the built bundles", () => {
  it("the preload, the main process and the renderer were built", () => {
    for (const bundle of [PRELOAD_BUNDLE, MAIN_BUNDLE]) expect(fs.existsSync(bundle), `${path.relative(ROOT, bundle)} is missing: run npm run package first`).toBe(true);
    expect(filesUnder(RENDERER_BUNDLE).length, `${path.relative(ROOT, RENDERER_BUNDLE)} is empty: run npm run package first`).toBeGreaterThan(0);
  });

  it("are not in the built bundles, the main process's included", () => {
    const bundles = [PRELOAD_BUNDLE, MAIN_BUNDLE, ...filesUnder(RENDERER_BUNDLE)];
    expect(bundles.length).toBeGreaterThan(2);
    // The pinned login route may sit in main and in the renderer's copy of the web policy, never in the
    // preload; every other credential marker is forbidden in all of them.
    const renderer = filesUnder(RENDERER_BUNDLE);
    expect(offenders(bundles, [MAIN_BUNDLE, ...renderer])).toEqual([]);
    expect(fs.readFileSync(PRELOAD_BUNDLE, "utf8")).not.toContain(PUBLIC_POLICY);
    // Main does carry it (the sign-in), so the allowance is not hiding a missing check.
    expect(fs.readFileSync(MAIN_BUNDLE, "utf8")).toContain(PUBLIC_POLICY);
    // The check reads the right bundle: the main process does carry the app-server's command line.
    const main = fs.readFileSync(MAIN_BUNDLE, "utf8");
    expect(main).toContain("features.code_mode_host=true");
    // And nothing of the separate Ask window it no longer opens: no `ragon web` sign-in link.
    expect(main).not.toContain("--print-url");
  });
});
