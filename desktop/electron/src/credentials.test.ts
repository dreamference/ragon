// AdminSession obtains the web grant in main after app-server sign-in. Check the preload
// and renderer sources and the packaged bundles for credentials and login code.
import fs from "node:fs";
import path from "node:path";
import { extractFile, listPackage } from "@electron/asar";
import { describe, expect, it } from "vitest";

const ROOT = path.join(__dirname, "..");
const UI_SRC = path.join(ROOT, "..", "ui", "src");
const PACKAGE_DIR = path.join(ROOT, "out", `Ragon-${process.platform}-${process.arch}`);
const APP_ASAR = process.platform === "darwin"
  ? path.join(PACKAGE_DIR, "Ragon.app", "Contents", "Resources", "app.asar")
  : path.join(PACKAGE_DIR, "resources", "app.asar");
const PRELOAD_BUNDLE = ".vite/build/preload.cjs";
const MAIN_BUNDLE = ".vite/build/early-bootstrap.cjs";
const RENDERER_PREFIX = ".vite/renderer/main_window/";
const SCANNED_EXTENSION = /\.(js|mjs|cjs|ts|tsx|html|css|json|map)$/;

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
    return SCANNED_EXTENSION.test(entry.name) ? [full] : [];
  });
}

// Vite embeds the public web policy in the renderer. Exempt the exact property and value,
// including object syntax used by minified JavaScript and JSON.
const POLICY_SIGN_IN_PATH = /([{,]\s*)(?:signInPath|"signInPath"|'signInPath')\s*:\s*(?:"\/api\/auth\/login"|'\/api\/auth\/login')(?=\s*[,}])/g;

// Vite can also embed a large JSON import as an escaped string passed to JSON.parse.
const ESCAPED_POLICY_SIGN_IN_PATH = /([{,]\s*)\\"signInPath\\"\s*:\s*\\"\/api\/auth\/login\\"(?=\s*[,}])/g;

describe("credentials stay in the main process", () => {
  it("are not in the preload's sources or Work's page", () => {
    const preloadSources = ["preload.ts", "api.ts", "theme.ts"].map((name) => path.join(ROOT, "src", name));
    const offenders = [...preloadSources, ...filesUnder(UI_SRC)].filter((file) => {
      const text = fs.readFileSync(file, "utf8");
      return FORBIDDEN.some((needle) => text.includes(needle));
    });
    expect(offenders).toEqual([]);
    // The preload imports nothing but the message shapes and the theme's argument (theme.ts, which imports nothing).
    const preload = fs.readFileSync(path.join(ROOT, "src", "preload.ts"), "utf8");
    const imports = [...preload.matchAll(/from "([^"]+)"/g)].map((match) => match[1]);
    expect(imports.sort()).toEqual(["./api", "./theme", "electron"]);
    expect(fs.readFileSync(path.join(ROOT, "src", "theme.ts"), "utf8")).not.toMatch(/^import /m);
  });
});

// The release workflows run this against the archive Forge creates in the packaged app.
describe.skipIf(process.env.RAGON_TEST_BUNDLES !== "1")("credentials stay out of the packaged bundles", () => {
  it("scans the main process, preload and renderer inside app.asar", () => {
    expect(fs.existsSync(APP_ASAR), `${path.relative(ROOT, APP_ASAR)} is missing: run npm run package first`).toBe(true);
    // ASAR lists entries with a leading separator in the host's path format.
    const files = listPackage(APP_ASAR, { isPack: false }).map((file) => file.slice(1).split(path.sep).join("/"));
    expect(files).toContain(PRELOAD_BUNDLE);
    expect(files).toContain(MAIN_BUNDLE);
    expect(files).toContain(`${RENDERER_PREFIX}index.html`);
    expect(files.some((file) => file.startsWith(RENDERER_PREFIX) && file.endsWith(".js"))).toBe(true);

    const bundles = files.filter((file) => file.startsWith(".vite/") && SCANNED_EXTENSION.test(file));
    const offenders = bundles.filter((file) => {
      const text = extractFile(APP_ASAR, file.split("/").join(path.sep)).toString("utf8");
      if (file === MAIN_BUNDLE) {
        expect(text.includes("/api/auth/login")).toBe(true);
        expect(text.includes("features.code_mode_host=true")).toBe(true);
        expect(text.includes("--print-url")).toBe(false);
      }
      const scanned = file.startsWith(RENDERER_PREFIX)
        ? text.replace(POLICY_SIGN_IN_PATH, "$1").replace(ESCAPED_POLICY_SIGN_IN_PATH, "$1")
        : text;
      return FORBIDDEN.some((needle) => (file !== MAIN_BUNDLE || needle !== "/api/auth/login") && scanned.includes(needle));
    });
    expect(offenders, "credential markers found in packaged bundles").toEqual([]);
  });
});
