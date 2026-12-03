/**
 * T4, the egress rule by construction and by the bundle (spec §6, §9):
 * - no URL outside a fixed allowlist in what the `.vsix` carries;
 * - the manifest's dependencies within a short allowlist, and no runtime package in the lockfile;
 * - no network module or browser network API in the extension's code;
 * - the webview's content security policy has no `connect-src`.
 *
 * What is scanned: a packed `.vsix` when there is one (`RAGON_VSIX`, or a `*.vsix` in this
 * folder), its entries inflated; otherwise every file `.vscodeignore` lets into the package, plus
 * `src/`, whose code becomes the bundle. Finding nothing to scan is a failure, never a pass.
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

/** Any scheme that reaches a network, with whatever follows up to a delimiter. */
const URL_PATTERN = /\b(?:https?|wss?|ftp):\/\/[^\s"'`<>()[\]{}\\,;]*/gi;

/** Network modules and browser network APIs the extension's code must not use. */
const NETWORK_CODE: readonly RegExp[] = [
  /\b(?:require\s*\(|from\s+|import\s*\(\s*)["'](?:node:)?(?:http|https|http2|tls|dgram|undici)["']/,
  /(?<![\w.])fetch\s*\(/,
  /\bXMLHttpRequest\b/,
  /\bWebSocket\b/,
  /\bEventSource\b/,
  /\bsendBeacon\b/,
];

/** A file and its text. */
interface Entry {
  name: string;
  text: string;
}

/** Turn one `.vscodeignore` line into a regular expression over a path relative to the root. */
function ignoreRegex(pattern: string): RegExp {
  const body = pattern
    .replace(/^\//, "")
    .replace(/[.+^${}()|[\]\\]/g, "\\$&")
    .replace(/\*\*\//g, "\u0000")
    .replace(/\*\*/g, "\u0001")
    .replace(/\*/g, "[^/]*")
    .replace(/\?/g, "[^/]")
    .replace(/\u0000/g, "(?:.*/)?")
    .replace(/\u0001/g, ".*");
  return new RegExp(`^${body}(?:/.*)?$`);
}

/** Every file under `dir`, as paths relative to the root with `/` separators. */
function walk(dir: string): string[] {
  const found: string[] = [];
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (name === "node_modules" || name === ".git") continue;
    if (statSync(path).isDirectory()) found.push(...walk(path));
    else found.push(relative(ROOT, path).split(sep).join("/"));
  }
  return found;
}

/** The files the package would carry (`.vscodeignore` applied), plus `src/`, which the bundle is made of. */
function stagedEntries(): Entry[] {
  const ignore = existsSync(join(ROOT, ".vscodeignore"))
    ? readFileSync(join(ROOT, ".vscodeignore"), "utf8")
        .split("\n")
        .map((line) => line.trim())
        .filter((line) => line && !line.startsWith("#") && !line.startsWith("!"))
        .map(ignoreRegex)
    : [];
  return walk(ROOT)
    .filter((name) => name.startsWith("src/") || !ignore.some((rule) => rule.test(name)))
    .filter((name) => !name.endsWith(".vsix") && !/\.test\.ts$/.test(name) && !name.startsWith("test/"))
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

/** The packed `.vsix`, when there is one. */
function packedVsix(): string | undefined {
  if (process.env.RAGON_VSIX) return process.env.RAGON_VSIX;
  const packed = readdirSync(ROOT).filter((name) => name.endsWith(".vsix"));
  return packed.length > 0 ? join(ROOT, packed.sort().at(-1) as string) : undefined;
}

/** What the test scans: the `.vsix`'s entries, or the staged files. */
function scanned(): Entry[] {
  const vsix = packedVsix();
  return vsix ? zipEntries(readFileSync(vsix)) : stagedEntries();
}

/** Every URL in the entries outside the allowlist, as `file: url`. */
export function foreignUrls(entries: Entry[]): string[] {
  const found: string[] = [];
  for (const { name, text } of entries) {
    for (const match of text.matchAll(URL_PATTERN)) {
      const url = match[0].replace(/[.:]+$/, "");
      if (!URL_ALLOWLIST.has(url)) found.push(`${name}: ${url}`);
    }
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
  const entries = scanned();
  // Nothing to scan proves nothing.
  expect(entries.length).toBeGreaterThan(0);
  expect(entries.some((entry) => /(^|\/)package\.json$/.test(entry.name))).toBe(true);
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
  // A URL built at run time still leaves its scheme in the bundle.
  expect(foreignUrls([{ name: "a.js", text: 'const u = "https://" + host;' }])).toEqual(["a.js: https://"]);
});

test("the manifest's dependencies are within the allowlist", () => {
  const manifest = JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8"));
  for (const section of RUNTIME_SECTIONS) {
    const value = manifest[section] ?? {};
    const names = Array.isArray(value) ? value : Object.keys(value);
    expect(names.filter((name: string) => !RUNTIME_DEPENDENCIES.has(name)), section).toEqual([]);
  }
  const dev = Object.keys(manifest.devDependencies ?? {});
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

test("the extension's code uses no network module or network API", () => {
  const code = walk(ROOT).filter(
    (name) => /^(src|media)\/.*\.(ts|js|mjs|cjs|html)$/.test(name) && !/\.test\.ts$/.test(name),
  );
  expect(code.length).toBeGreaterThan(0);
  const offending = code.flatMap((name) => {
    const text = readFileSync(join(ROOT, name), "utf8");
    return NETWORK_CODE.filter((rule) => rule.test(text)).map((rule) => `${name}: ${rule.source}`);
  });
  expect(offending).toEqual([]);
});

test("the webview's policy has no connect-src and loads only from the extension", () => {
  const source = "vscode-webview://resource";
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
  const elsewhere = walk(ROOT).filter(
    (name) => /^(src|media)\//.test(name) && !/\.test\.ts$/.test(name),
  );
  expect(elsewhere.length).toBeGreaterThan(0);
  const directive = /connect-src\s+[^\s`]/i;
  expect(elsewhere.filter((name) => directive.test(readFileSync(join(ROOT, name), "utf8")))).toEqual([]);
  expect(directive.test(`"connect-src https://x.invalid"`)).toBe(true);
});
