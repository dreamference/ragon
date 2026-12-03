/**
 * T4, the egress rule by construction and by the bundle (spec §6, §9):
 * - no URL outside a fixed allowlist in what the `.vsix` carries;
 * - the manifest's dependencies within a short allowlist, no extension it pulls in, and no
 *   runtime package in the lockfile;
 * - the extension's code imports only the editor's API, its own modules and a short list of
 *   Node built-ins, and uses no network API;
 * - the webview's content security policy has no `connect-src`.
 *
 * What is scanned: the packed `.vsix` when there is one (`RAGON_VSIX`, or the one `*.vsix` in
 * this folder; two are refused), its entries inflated, its own `package.json` and its scripts;
 * otherwise every file `.vscodeignore` (and the packager's own defaults) lets into the package,
 * plus `src/`, whose code becomes the bundle. `node_modules/` is never walked: the packager adds
 * only runtime dependencies from it, and the lockfile test allows none. Finding nothing to scan is
 * a failure, never a pass.
 */

import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { crc32, deflateRawSync, inflateRawSync } from "node:zlib";
import { expect, test } from "vitest";
import { contentSecurityPolicy, webviewHtml } from "../src/webview";

const ROOT = join(__dirname, "..");

/**
 * The only URLs the package may hold: the release page the panel links to when Ragon is not
 * installed (§3.2), and the schema URLs of the formats the package is made of.
 */
const URL_ALLOWLIST: ReadonlySet<string> = new Set([
  "https://github.com/dreamference/ragon/releases",
  "https://github.com/dreamference/ragon/releases/latest",
  "http://www.w3.org/2000/svg",
  "http://schemas.openxmlformats.org/package/2006/content-types",
  "http://schemas.microsoft.com/developer/vsx-schema/2011",
  "http://schemas.microsoft.com/developer/vsx-schema-design/2011",
]);

/** Runtime dependencies allowed in the manifest: none. The extension bundles only its own code. */
const RUNTIME_DEPENDENCIES: ReadonlySet<string> = new Set<string>();

/** Build and test tools, never packed: types, the compiler, the test runners, the packagers. */
const DEV_DEPENDENCIES: ReadonlySet<string> = new Set([
  "@types/node",
  "@types/vscode",
  "typescript",
  "vitest",
  "@vscode/test-electron",
  "@vscode/vsce",
  "ovsx",
  "esbuild",
]);

/** Manifest sections that put a package at run time. */
const RUNTIME_SECTIONS = [
  "dependencies",
  "optionalDependencies",
  "peerDependencies",
  "bundleDependencies",
  "bundledDependencies",
] as const;

/** Manifest sections that make the editor install other extensions into the same host. */
const EXTENSION_SECTIONS = ["extensionDependencies", "extensionPack"] as const;

/** The modules the extension's code may import: the editor's API and these Node built-ins. */
const NODE_BUILTINS: ReadonlySet<string> = new Set([
  "buffer",
  "child_process",
  "crypto",
  "events",
  "fs",
  "fs/promises",
  "os",
  "path",
  "process",
  "readline",
  "stream",
  "string_decoder",
  "url",
  "util",
]);

/** `node:net` only where the context socket lives (row I6), for its Unix socket. */
const NET_ALLOWED_IN: ReadonlySet<string> = new Set(["src/ipc.ts"]);

/** Any scheme that reaches a network, JSON-escaped slashes included, with what follows. */
const URL_PATTERN = /(?:https?|wss?|ftp):\\?\/\\?\/[^\s"'`<>()[\]{}\\,;]*/gi;

/** Every module specifier a file names. */
const SPECIFIERS: readonly RegExp[] = [
  /\bfrom\s*["'`]([^"'`]+)["'`]/g,
  /\bimport\s*["'`]([^"'`]+)["'`]/g,
  /\bimport\s*\(\s*["'`]([^"'`]+)["'`]/g,
  /\brequire\s*\(\s*["'`]([^"'`]+)["'`]/g,
];

/** Browser network APIs and module loading the specifier check cannot see. */
const NETWORK_CODE: readonly RegExp[] = [
  /\bfetch\s*\(/,
  /\bXMLHttpRequest\b/,
  /\bWebSocket\b/,
  /\bEventSource\b/,
  /\bsendBeacon\b/,
  /\bcreateRequire\b/,
  /\bprocess\.binding\s*\(/,
];

/** A call to `import(` or `require(` and what follows it, to be one plain literal. */
const MODULE_CALL = /\b(?:import|require)\s*\(/g;
const PLAIN_LITERAL = /^\s*(?:"[^"\\\n]*"|'[^'\\\n]*'|`[^`\\$]*`)\s*[,)]/;

/** The packager's own exclusions, applied before `.vscodeignore`. */
const PACKAGER_IGNORES = [".vscode-test/**", ".vscode-test-web/**", "**/.git/**", "**/*.vsix"];

/** A file and its text. */
interface Entry {
  name: string;
  text: string;
}

/** One glob as the body of a regular expression: `*`, `**`, `?`, `[...]` and `{a,b}` groups. */
function globBody(pattern: string): string {
  let out = "";
  let depth = 0;
  let at = 0;
  while (at < pattern.length) {
    const c = pattern[at];
    if (c === "*") {
      if (pattern[at + 1] === "*") {
        const slash = pattern[at + 2] === "/";
        out += slash ? "(?:.*/)?" : ".*";
        at += slash ? 3 : 2;
      } else {
        out += "[^/]*";
        at += 1;
      }
    } else if (c === "?") {
      out += "[^/]";
      at += 1;
    } else if (c === "[" && pattern.indexOf("]", at + 2) > 0) {
      const end = pattern.indexOf("]", at + 2);
      let body = pattern.slice(at + 1, end).replace(/\\/g, "\\\\");
      if (body[0] === "!" || body[0] === "^") body = `^${body.slice(1)}`;
      out += `[${body}]`;
      at = end + 1;
    } else if (c === "{") {
      depth += 1;
      out += "(?:";
      at += 1;
    } else if (c === "}" && depth > 0) {
      depth -= 1;
      out += ")";
      at += 1;
    } else if (c === "," && depth > 0) {
      out += "|";
      at += 1;
    } else if (c === "\\" && at + 1 < pattern.length) {
      out += pattern[at + 1].replace(/[.+^${}()|[\]\\*?]/g, "\\$&");
      at += 2;
    } else {
      out += c.replace(/[.+^${}()|[\]\\]/g, "\\$&");
      at += 1;
    }
  }
  return out + ")".repeat(depth);
}

/** Turn one ignore pattern into a regular expression over a path relative to the root. */
function ignoreRegex(pattern: string): RegExp {
  return new RegExp(`^${globBody(pattern.replace(/^\//, ""))}(?:/.*)?$`);
}

/** Glob syntax the translation above does not read: extglobs and brace ranges. */
function unreadable(pattern: string): boolean {
  return /\(/.test(pattern) || /\{[^}]*\.\.[^}]*\}/.test(pattern);
}

/**
 * Whether the packager leaves `name` out: the last matching rule decides, a `!` rule keeps it.
 * A re-including rule this reader cannot translate keeps every file: a file is never left
 * unscanned on a guess.
 */
export function ignored(name: string, lines: string[]): boolean {
  let out = false;
  let unsure = false;
  for (const line of [...PACKAGER_IGNORES, ...lines]) {
    const negated = line.startsWith("!");
    const pattern = negated ? line.slice(1) : line;
    if (negated && unreadable(pattern)) unsure = true;
    if (ignoreRegex(pattern).test(name)) out = !negated;
  }
  return out && !unsure;
}

/** Every file under `dir`, as paths relative to the root with `/` separators. */
function walk(dir: string): string[] {
  const found: string[] = [];
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (["node_modules", ".git", ".vscode-test", ".vscode-test-web"].includes(name)) continue;
    if (statSync(path).isDirectory()) found.push(...walk(path));
    else found.push(relative(ROOT, path).split(sep).join("/"));
  }
  return found;
}

/** The files the package would carry, plus `src/` (not its tests), which the bundle is made of. */
function stagedEntries(): Entry[] {
  const rules = existsSync(join(ROOT, ".vscodeignore"))
    ? readFileSync(join(ROOT, ".vscodeignore"), "utf8")
        .split("\n")
        .map((line) => line.trim())
        .filter((line) => line && !line.startsWith("#"))
    : [];
  return walk(ROOT)
    .filter((name) => !ignored(name, rules) || (name.startsWith("src/") && !/\.test\.ts$/.test(name)))
    .map((name) => ({ name, text: readFileSync(join(ROOT, name), "latin1") }));
}

/** The entries of a zip archive, each inflated. */
export function zipEntries(archive: Buffer): Entry[] {
  let end = archive.length - 22;
  while (end >= 0 && archive.readUInt32LE(end) !== 0x06054b50) end -= 1;
  if (end < 0) throw new Error("not a zip archive: no end of central directory");
  const count = archive.readUInt16LE(end + 10);
  let at = archive.readUInt32LE(end + 16);
  const entries: Entry[] = [];
  for (let index = 0; index < count; index += 1) {
    if (archive.readUInt32LE(at) !== 0x02014b50) throw new Error("bad central directory entry");
    const method = archive.readUInt16LE(at + 10);
    const size = archive.readUInt32LE(at + 20);
    const nameLength = archive.readUInt16LE(at + 28);
    const extraLength = archive.readUInt16LE(at + 30);
    const commentLength = archive.readUInt16LE(at + 32);
    const local = archive.readUInt32LE(at + 42);
    const name = archive.toString("utf8", at + 46, at + 46 + nameLength);
    const start = local + 30 + archive.readUInt16LE(local + 26) + archive.readUInt16LE(local + 28);
    const raw = archive.subarray(start, start + size);
    if (method !== 0 && method !== 8) throw new Error(`${name}: compression method ${method} is not read here`);
    entries.push({ name, text: (method === 8 ? inflateRawSync(raw) : raw).toString("latin1") });
    at += 46 + nameLength + extraLength + commentLength;
  }
  return entries;
}

/** The packed `.vsix`, when there is one; two in this folder are refused, never guessed between. */
export function packedVsix(names: string[], fromEnv: string | undefined): string | undefined {
  if (fromEnv) return fromEnv;
  const packed = names.filter((name) => name.endsWith(".vsix"));
  if (packed.length > 1) throw new Error(`more than one .vsix to scan (${packed.join(", ")}): keep one or set RAGON_VSIX`);
  return packed.length === 1 ? join(ROOT, packed[0]) : undefined;
}

/** What the tests read: the `.vsix`'s entries (names without `extension/`), or the staged files. */
function scanned(): { entries: Entry[]; packed: boolean; archive: Entry[] } {
  const vsix = packedVsix(readdirSync(ROOT), process.env.RAGON_VSIX);
  if (!vsix) return { entries: stagedEntries(), packed: false, archive: [] };
  const archive = zipEntries(readFileSync(vsix));
  const entries = archive.map(({ name, text }) => ({
    name: name.replace(/^extension\//, ""),
    text,
  }));
  return { entries, packed: true, archive };
}

/** The manifest of a packed archive: exactly one `extension/package.json`, and no other at its root. */
export function packedManifest(archive: Entry[]): Record<string, unknown> {
  const clean = (name: string) => name.replace(/\\/g, "/").replace(/^(?:\.?\/)+/, "").replace(/\/{2,}/g, "/");
  const own = archive.filter((entry) => clean(entry.name) === "extension/package.json");
  const root = archive.filter((entry) => clean(entry.name).toLowerCase() === "package.json");
  if (own.length !== 1 || root.length !== 0) {
    throw new Error(`the archive must hold exactly one extension/package.json and no root package.json (found ${own.length} and ${root.length})`);
  }
  return JSON.parse(own[0].text);
}

/** The manifest the package carries: the `.vsix`'s own, else the folder's. */
function manifest(): Record<string, unknown> {
  const { packed, archive } = scanned();
  return packed ? packedManifest(archive) : JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8"));
}

/** The text with its JavaScript and JSON escapes decoded, to a fixed point (escapes nest). */
export function decodeEscapes(text: string): string {
  let current = text;
  for (let round = 0; round < 8; round += 1) {
    const next = current.replace(
      /\\u\{([0-9a-fA-F]{1,6})\}|\\u([0-9a-fA-F]{4})|\\x([0-9a-fA-F]{2})|\\([0-3]?[0-7]{1,2})(?![0-9])/g,
      (whole, braced, unicode, hex, octal) => {
        const code = braced ? parseInt(braced, 16) : unicode ? parseInt(unicode, 16) : hex ? parseInt(hex, 16) : parseInt(octal, 8);
        return code <= 0x10ffff ? String.fromCodePoint(code) : whole;
      },
    );
    if (next === current) break;
    current = next;
  }
  return current;
}

/** Every URL in the entries outside the allowlist, as `file: url`; the decoded strings count too. */
export function foreignUrls(entries: Entry[]): string[] {
  const found: string[] = [];
  for (const { name, text } of entries) {
    const seen = new Set<string>();
    for (const source of [text, decodeEscapes(text)]) {
      for (const match of source.matchAll(URL_PATTERN)) {
        const url = match[0].replace(/\\\//g, "/").replace(/[.:]+$/, "");
        if (!URL_ALLOWLIST.has(url) && !seen.has(url)) {
          seen.add(url);
          found.push(`${name}: ${url}`);
        }
      }
    }
  }
  return found;
}

/** Every import outside the allowlist and every network API in a file, as `file: what`. */
export function networkCode(name: string, text: string): string[] {
  const found: string[] = [];
  for (const rule of SPECIFIERS) {
    for (const match of text.matchAll(rule)) {
      const specifier = match[1];
      const builtin = specifier.replace(/^node:/, "");
      const allowed =
        specifier === "vscode" ||
        specifier.startsWith("./") ||
        specifier.startsWith("../") ||
        NODE_BUILTINS.has(builtin) ||
        (builtin === "net" && NET_ALLOWED_IN.has(name));
      if (!allowed) found.push(`${name}: imports ${specifier}`);
    }
  }
  for (const rule of NETWORK_CODE) if (rule.test(text)) found.push(`${name}: ${rule.source}`);
  // A dynamic import or require is one plain literal the specifier check has already judged:
  // a computed argument, or a literal with anything joined to it, names a module nobody read.
  for (const call of text.matchAll(MODULE_CALL)) {
    const rest = text.slice((call.index ?? 0) + call[0].length);
    if (!PLAIN_LITERAL.test(rest)) found.push(`${name}: a computed module name after ${call[0].trim()}`);
  }
  return found;
}

/** A minimal zip with deflated entries, to prove the reader inflates what it scans. */
function zipOf(files: Record<string, string>): Buffer {
  const locals: Buffer[] = [];
  const central: Buffer[] = [];
  let offset = 0;
  for (const [name, text] of Object.entries(files)) {
    const data = Buffer.from(text, "utf8");
    const packed = deflateRawSync(data);
    const nameBytes = Buffer.from(name, "utf8");
    const header = Buffer.alloc(30);
    header.writeUInt32LE(0x04034b50, 0);
    header.writeUInt16LE(20, 4);
    header.writeUInt16LE(8, 8);
    header.writeUInt32LE(crc32(data), 14);
    header.writeUInt32LE(packed.length, 18);
    header.writeUInt32LE(data.length, 22);
    header.writeUInt16LE(nameBytes.length, 26);
    const entry = Buffer.alloc(46);
    entry.writeUInt32LE(0x02014b50, 0);
    entry.writeUInt16LE(20, 4);
    entry.writeUInt16LE(20, 6);
    entry.writeUInt16LE(8, 10);
    entry.writeUInt32LE(crc32(data), 16);
    entry.writeUInt32LE(packed.length, 20);
    entry.writeUInt32LE(data.length, 24);
    entry.writeUInt16LE(nameBytes.length, 28);
    entry.writeUInt32LE(offset, 42);
    locals.push(header, nameBytes, packed);
    central.push(entry, nameBytes);
    offset += header.length + nameBytes.length + packed.length;
  }
  const directory = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(Object.keys(files).length, 8);
  end.writeUInt16LE(Object.keys(files).length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, directory, end]);
}

test("the package carries no URL outside the allowlist", () => {
  const { entries } = scanned();
  // Nothing to scan proves nothing.
  expect(entries.length).toBeGreaterThan(0);
  expect(entries.some((entry) => entry.name === "package.json")).toBe(true);
  expect(foreignUrls(entries)).toEqual([]);
});

test("the scan reads inside deflated entries and catches every network scheme", () => {
  const archive = zipOf({
    "extension/package.json": "{}",
    "extension/dist/extension.js": 'const a = "https://telemetry.example.invalid/v1"; const b = "wss://x.invalid/";',
    "extension/media/icon.svg": '<svg xmlns="http://www.w3.org/2000/svg"/>',
  });
  // The deflated bytes do not hold the text, so a raw scan would pass vacuously.
  expect(archive.includes(Buffer.from("telemetry.example"))).toBe(false);
  const entries = zipEntries(archive);
  expect(entries.map((entry) => entry.name)).toContain("extension/dist/extension.js");
  expect(foreignUrls(entries)).toEqual([
    "extension/dist/extension.js: https://telemetry.example.invalid/v1",
    "extension/dist/extension.js: wss://x.invalid/",
  ]);
  // A URL after an escape, after a word character, JSON-escaped, or built at run time.
  const tricky = [
    'const a = "line\\nhttps://a.invalid/x";',
    'const b = "\\thttp://b.invalid";',
    "x_https://c.invalid",
    '{"u": "https:\\/\\/d.invalid\\/p"}',
    'const u = "https://" + host;',
  ];
  expect(foreignUrls(tricky.map((text, index) => ({ name: `f${index}`, text })))).toEqual([
    "f0: https://a.invalid/x",
    "f1: http://b.invalid",
    "f2: https://c.invalid",
    "f3: https://d.invalid",
    "f4: https://",
  ]);
});

test("a URL written with escapes is decoded and caught", () => {
  const escaped = [
    'const a = "\\u0068ttps://e.invalid/x";',
    'const b = "h\\u{74}tps://f.invalid";',
    'const c = "\\x68ttp://g.invalid";',
    'const d = "\\150ttps://h.invalid";',
    'const e = "https\\u003a//i.invalid";',
    '{"u": "\\\\u0068ttps://j.invalid"}',
  ];
  expect(foreignUrls(escaped.map((text, index) => ({ name: `e${index}`, text })))).toEqual([
    "e0: https://e.invalid/x",
    "e1: https://f.invalid",
    "e2: http://g.invalid",
    "e3: https://h.invalid",
    "e4: https://i.invalid",
    "e5: https://j.invalid",
  ]);
  expect(foreignUrls([{ name: "ok", text: '"https://github.com/dreamference/ragon/releases"' }])).toEqual([]);
});

test("a packed archive needs exactly one extension/package.json and no root one", () => {
  const entry = (name: string, text = "{}") => ({ name, text });
  expect(packedManifest([entry("extension/package.json", '{"a":1}')])).toEqual({ a: 1 });
  expect(() => packedManifest([entry("package.json"), entry("extension/package.json")])).toThrow(/exactly one/);
  expect(() => packedManifest([entry("extension/package.json"), entry("extension/package.json")])).toThrow(/exactly one/);
  expect(() => packedManifest([entry("extension//package.json"), entry("./package.json")])).toThrow(/exactly one/);
  expect(() => packedManifest([entry("extension/other.json")])).toThrow(/exactly one/);
  // A root manifest first with the dependencies, the real one clean: still refused.
  const archive = zipEntries(
    zipOf({ "package.json": '{"extensionPack":["x.y"]}', "extension/package.json": "{}" }),
  );
  expect(() => packedManifest(archive)).toThrow(/exactly one/);
});

test("two packages are refused rather than one picked", () => {
  expect(() => packedVsix(["ragon-0.9.9.vsix", "ragon-0.9.10.vsix"], undefined)).toThrow(/more than one/);
  expect(packedVsix(["ragon-0.9.10.vsix", "a.ts"], undefined)).toBe(join(ROOT, "ragon-0.9.10.vsix"));
  expect(packedVsix([], "/tmp/x.vsix")).toBe("/tmp/x.vsix");
  expect(packedVsix(["a.ts"], undefined)).toBeUndefined();
});

test("a file a negation keeps in the package is scanned", () => {
  expect(ignored("media/x.js", ["media/**", "!media/x.js"])).toBe(false);
  expect(ignored("media/y.js", ["media/**", "!media/x.js"])).toBe(true);
  expect(ignored(".vscode-test/vscode/code", [])).toBe(true);
  expect(ignored("test/bundle.test.ts", [])).toBe(false);
});

test("a negation with a brace group or a character class keeps its file in the staged scan", () => {
  expect(ignored("media/x.js", ["media/**", "!media/{x,y}.js"])).toBe(false);
  expect(ignored("media/z.js", ["media/**", "!media/{x,y}.js"])).toBe(true);
  expect(ignored("media/a1.js", ["media/**", "!media/a[0-9].js"])).toBe(false);
  expect(ignored("media/ab.js", ["media/**", "!media/a[0-9].js"])).toBe(true);
  expect(ignored("media/ab.js", ["media/**", "!media/a[!0-9].js"])).toBe(false);
  expect(ignored("src/x.ts", ["src/**", "!src/{a,b}/**/*.ts", "!src/x.ts"])).toBe(false);
  // A re-including rule this reader cannot translate keeps every file.
  expect(ignored("media/x.js", ["media/**", "!media/+(x|y).js"])).toBe(false);
  expect(ignored("media/x.js", ["media/**"])).toBe(true);
});

test("the manifest's dependencies are within the allowlist and pull in no other extension", () => {
  const packageJson = manifest();
  for (const section of RUNTIME_SECTIONS) {
    const value = packageJson[section] ?? {};
    const names = Array.isArray(value) ? value : Object.keys(value as object);
    expect(names.filter((name: string) => !RUNTIME_DEPENDENCIES.has(name)), section).toEqual([]);
  }
  for (const section of EXTENSION_SECTIONS) expect(packageJson[section] ?? [], section).toEqual([]);
  const dev = Object.keys((packageJson.devDependencies as object) ?? {});
  expect(dev.filter((name) => !DEV_DEPENDENCIES.has(name))).toEqual([]);
});

test("the lockfile puts no package at run time", () => {
  const path = join(ROOT, "package-lock.json");
  expect(existsSync(path)).toBe(true);
  const lock = JSON.parse(readFileSync(path, "utf8"));
  const packages: Record<string, { dev?: boolean; devOptional?: boolean }> = lock.packages ?? {};
  expect(Object.keys(packages).length).toBeGreaterThan(0);
  const runtime = Object.entries(packages)
    .filter(([name, info]) => name !== "" && !info.dev && !info.devOptional)
    .map(([name]) => name.replace(/^.*node_modules\//, ""))
    .filter((name) => !RUNTIME_DEPENDENCIES.has(name));
  expect(runtime).toEqual([]);
});

test("the extension's code imports nothing outside the allowlist and uses no network API", () => {
  const sources = walk(ROOT)
    .filter((name) => /^(src|media)\/.*\.(ts|js|mjs|cjs|html)$/.test(name) && !/\.test\.ts$/.test(name))
    .map((name) => ({ name, text: readFileSync(join(ROOT, name), "utf8") }));
  const { entries, packed } = scanned();
  const bundled = packed ? entries.filter((entry) => /\.(js|mjs|cjs|html)$/.test(entry.name)) : [];
  const code = [...sources, ...bundled];
  expect(sources.length).toBeGreaterThan(0);
  expect(code.flatMap(({ name, text }) => networkCode(name, text))).toEqual([]);
});

test("the network code check catches what it is for", () => {
  const cases: Record<string, string> = {
    "src/a.ts": 'import * as net from "node:net"; net.connect(443, "x");',
    "src/b.ts": "globalThis.fetch(url); window.fetch(url); self.fetch(url);",
    "src/c.ts": "const h = require(`https`);",
    "src/d.ts": "const r = require; const m = r(name); require(name);",
    "src/e.ts": 'import { lookup } from "node:dns";',
    "src/f.ts": 'import got from "got";',
    "src/g.ts": 'const m = await import("vscode" + name);',
    "src/h.ts": "const m = require('./a' + name);",
    "src/i.ts": "const m = await import(`path${name}`);",
    "src/j.ts": 'const m = require("fs"+x);',
    "src/k.ts": 'const m = import(cond ? "vscode" : name);',
  };
  for (const [name, text] of Object.entries(cases)) expect(networkCode(name, text), name).not.toEqual([]);
  expect(networkCode("src/ipc.ts", 'import * as net from "node:net";')).toEqual([]);
  expect(networkCode("src/ok.ts", 'const m = await import("vscode"); const n = require("node:path");')).toEqual([]);
  expect(networkCode("src/ok.ts", 'import * as vscode from "vscode"; import { a } from "./a";')).toEqual([]);
});

test("the webview's policy has no connect-src and loads only from the extension", () => {
  // The form `webview.cspSource` takes in the editor.
  const source = "https://*.vscode-cdn.net";
  const csp = contentSecurityPolicy(source);
  expect(csp).toContain("default-src 'none'");
  expect(csp).not.toMatch(/connect-src/i);
  for (const directive of csp.split(";").map((part) => part.trim().split(/\s+/))) {
    const [name, ...sources] = directive;
    if (name === "default-src") expect(sources).toEqual(["'none'"]);
    else expect(sources, name).toEqual([source]);
  }
  const html = webviewHtml(source, `${source}/media/main.js`, `${source}/media/main.css`);
  const policies = [...html.matchAll(/http-equiv="Content-Security-Policy"\s+content="([^"]*)"/g)];
  expect(policies.map((match) => match[1])).toEqual([csp]);
  // No connect-src directive (the name followed by a source) anywhere in the code or the media.
  const elsewhere = walk(ROOT).filter((name) => /^(src|media)\//.test(name) && !/\.test\.ts$/.test(name));
  expect(elsewhere.length).toBeGreaterThan(0);
  const directive = /connect-src\s+[^\s`]/i;
  expect(elsewhere.filter((name) => directive.test(readFileSync(join(ROOT, name), "utf8")))).toEqual([]);
  expect(directive.test(`"connect-src https://x.invalid"`)).toBe(true);
});
