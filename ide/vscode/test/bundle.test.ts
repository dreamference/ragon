/**
 * T4, the egress rule by construction and by the bundle (spec §6, §9):
 * - the packed `.vsix` artifact carries no URL outside a fixed allowlist, holds one valid
 *   `extension/package.json` within the dependency allowlist (pulling in no other extension), and
 *   bundles only clean code;
 * - in CI and release gates (`CI`, `GITHUB_ACTIONS`, `RAGON_REQUIRE_VSIX` or `RAGON_VSIX`), a
 *   missing `.vsix` fails closed rather than falling back to staged files;
 * - every source and media file in the tree also passes the URL, dependency, lockfile, import and
 *   webview content-security-policy checks without `.vscodeignore` filtering.
 */

import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative, sep } from "node:path";
import { crc32, deflateRawSync, inflateRawSync } from "node:zlib";
import { buildSync } from "esbuild";
import { expect, test } from "vitest";
import { checkCompat, PROTOCOL } from "../src/compat";
import { extensionReleaseVersion } from "../src/session";
import { contentSecurityPolicy, webviewHtml } from "../src/webview";
import { panelProblems } from "../scripts/panel.mjs";
import { panelNetworkCode } from "./panel-network";

const ROOT = join(__dirname, "..");

/**
 * The only URLs the package may hold: the release page the panel links to when Ragon is not
 * installed (§3.2), and the schema URLs of the formats the package is made of.
 */
const URL_ALLOWLIST: ReadonlySet<string> = new Set([
  "https://github.com/dreamference/ragon/releases",
  "https://github.com/dreamference/ragon/releases/latest",
  "https://github.com/dreamference/ragon/releases/latest/download/install.sh",
  "http://www.w3.org/2000/svg",
  "http://schemas.openxmlformats.org/package/2006/content-types",
  "http://schemas.microsoft.com/developer/vsx-schema/2011",
  "http://schemas.microsoft.com/developer/vsx-schema-design/2011",
]);

/** The minified desktop/ui panel, in the tree or in the archive: built by scripts/panel.mjs, never a tracked file. */
const PANEL = /^(?:extension\/)?media\/main\.js$/;

/** XML namespace names React compares elements against, allowed in the panel alone. They are names, never addresses it opens. */
const PANEL_NAMESPACES: ReadonlySet<string> = new Set([
  "http://www.w3.org/1998/Math/MathML",
  "http://www.w3.org/1999/xlink",
  "http://www.w3.org/XML/1998/namespace",
]);

/** Runtime dependencies allowed in the manifest: none. The extension bundles only its own code. */
const RUNTIME_DEPENDENCIES: ReadonlySet<string> = new Set<string>();

/** Build and test tools (plus build-time bundled pure parsers), never packed as runtime deps. */
const DEV_DEPENDENCIES: ReadonlySet<string> = new Set([
  "@types/node",
  "@types/vscode",
  "smol-toml",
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

/** Browser network APIs and dynamic module loaders the extension must never touch. */
const FORBIDDEN_GLOBALS: ReadonlySet<string> = new Set([
  "XMLHttpRequest",
  "WebSocket",
  "EventSource",
  "sendBeacon",
  "createRequire",
]);

/** Keywords after which `/` begins a regular expression literal rather than division. */
const REGEX_KEYWORDS: ReadonlySet<string> = new Set([
  "await",
  "case",
  "delete",
  "do",
  "else",
  "in",
  "instanceof",
  "new",
  "of",
  "return",
  "throw",
  "typeof",
  "void",
  "yield",
]);

/** Any scheme that reaches a network, with what follows in raw or grammar-decoded text. */
const URL_PATTERN = /(?:https?|wss?|ftp):\/\/[^\s"'`<>()[\]{}\\,;]*/gi;

const JS_SINGLE_ESCAPES: Readonly<Record<string, string>> = {
  "'": "'",
  '"': '"',
  "\\": "\\",
  b: "\b",
  f: "\f",
  n: "\n",
  r: "\r",
  t: "\t",
  v: "\v",
};

const JSON_ESCAPES: Readonly<Record<string, string>> = {
  '"': '"',
  "\\": "\\",
  "/": "/",
  b: "\b",
  f: "\f",
  n: "\n",
  r: "\r",
  t: "\t",
};

/** A file and its text. */
interface Entry {
  name: string;
  text: string;
}

/** A lexical token of JavaScript or TypeScript source. */
interface JsToken {
  kind: "ident" | "string" | "template_part" | "punct" | "other";
  value: string;
}

/** Every file under `dir`, as paths relative to `root` with `/` separators. */
function walk(dir: string, root: string = ROOT): string[] {
  const found: string[] = [];
  for (const name of readdirSync(dir)) {
    if (["node_modules", ".git", ".vscode-test", ".vscode-test-web"].includes(name)) continue;
    const path = join(dir, name);
    if (statSync(path).isDirectory()) found.push(...walk(path, root));
    else found.push(relative(root, path).split(sep).join("/"));
  }
  return found;
}

/** Unfiltered non-test source and asset entries in the extension tree (never `.vscodeignore`-filtered). */
function sourceEntries(root: string = ROOT): Entry[] {
  return walk(root, root)
    .filter(
      (name) =>
        !name.startsWith("test/") &&
        !/\.test\.[cm]?[jt]sx?$/.test(name) &&
        !name.endsWith(".vsix") &&
        name !== "package-lock.json",
    )
    .map((name) => ({ name, text: readFileSync(join(root, name), "utf8") }));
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
    entries.push({ name, text: (method === 8 ? inflateRawSync(raw) : raw).toString("utf8") });
    at += 46 + nameLength + extraLength + commentLength;
  }
  return entries;
}

/** Whether the current run is a CI or release gate that must scan an actual `.vsix` artifact. */
export function vsixRequired(env: NodeJS.ProcessEnv = process.env): boolean {
  if (env.RAGON_VSIX !== undefined) return true;
  if (env.RAGON_REQUIRE_VSIX && env.RAGON_REQUIRE_VSIX !== "0" && env.RAGON_REQUIRE_VSIX !== "false") {
    return true;
  }
  return env.CI === "true" || env.CI === "1" || env.GITHUB_ACTIONS === "true";
}

/**
 * Resolve the packed `.vsix` path when present.
 * An explicit `RAGON_VSIX` that is empty or missing fails closed; multiple `.vsix` files are refused.
 */
export function packedVsix(
  names: string[],
  fromEnv: string | undefined,
  root: string = ROOT,
): string | undefined {
  if (fromEnv !== undefined) {
    const trimmed = fromEnv.trim();
    if (!trimmed) throw new Error("RAGON_VSIX is set but empty: pass an existing .vsix path");
    if (!existsSync(trimmed) || !statSync(trimmed).isFile()) {
      throw new Error(`RAGON_VSIX does not name an existing .vsix file: ${trimmed}`);
    }
    return trimmed;
  }
  const packed = names.filter((name) => name.endsWith(".vsix"));
  if (packed.length > 1) {
    throw new Error(`more than one .vsix to scan (${packed.join(", ")}): keep one or set RAGON_VSIX`);
  }
  return packed.length === 1 ? join(root, packed[0]) : undefined;
}

/** Require an actual `.vsix` artifact, throwing when none is present. */
export function requirePackedVsix(
  names: string[],
  env: NodeJS.ProcessEnv = process.env,
  root: string = ROOT,
): string {
  const vsix = packedVsix(names, env.RAGON_VSIX, root);
  if (!vsix) {
    throw new Error(
      "the T4 bundle gate requires a packed .vsix artifact: run `npm run package` first or set RAGON_VSIX",
    );
  }
  return vsix;
}

/** The manifest of a packed archive: exactly one `extension/package.json`, and no other at its root. */
export function packedManifest(archive: Entry[]): Record<string, unknown> {
  const clean = (name: string) =>
    name.replace(/\\/g, "/").replace(/^(?:\.?\/)+/, "").replace(/\/{2,}/g, "/");
  const own = archive.filter((entry) => clean(entry.name) === "extension/package.json");
  const root = archive.filter((entry) => clean(entry.name).toLowerCase() === "package.json");
  if (own.length !== 1 || root.length !== 0) {
    throw new Error(
      `the archive must hold exactly one extension/package.json and no root package.json (found ${own.length} and ${root.length})`,
    );
  }
  return JSON.parse(own[0].text) as Record<string, unknown>;
}

/** Validate a manifest's dependency and extension sections against the allowlists. */
export function manifestProblems(packageJson: Record<string, unknown>): string[] {
  const problems: string[] = [];
  for (const section of RUNTIME_SECTIONS) {
    const value = packageJson[section] ?? {};
    const names = Array.isArray(value) ? value : Object.keys(value as object);
    for (const name of names) {
      if (!RUNTIME_DEPENDENCIES.has(String(name))) problems.push(`${section}: ${String(name)}`);
    }
  }
  for (const section of EXTENSION_SECTIONS) {
    const value = packageJson[section] ?? [];
    const items = Array.isArray(value) ? value : [value];
    for (const item of items) problems.push(`${section}: ${String(item)}`);
  }
  const dev = Object.keys((packageJson.devDependencies as object) ?? {});
  for (const name of dev) {
    if (!DEV_DEPENDENCIES.has(name)) problems.push(`devDependencies: ${name}`);
  }
  return problems;
}

/** Decode one RFC 8259 JSON string body (without surrounding quotes), or `undefined` if invalid. */
function unescapeJsonBody(body: string): string | undefined {
  let out = "";
  let at = 0;
  while (at < body.length) {
    const code = body.charCodeAt(at);
    if (code < 0x20) return undefined;
    const ch = body[at];
    if (ch !== "\\") {
      out += ch;
      at += 1;
      continue;
    }
    if (at + 1 >= body.length) return undefined;
    const esc = body[at + 1];
    if (esc in JSON_ESCAPES) {
      out += JSON_ESCAPES[esc];
      at += 2;
    } else if (esc === "u") {
      const hex = body.slice(at + 2, at + 6);
      if (!/^[0-9a-fA-F]{4}$/.test(hex)) return undefined;
      out += String.fromCharCode(parseInt(hex, 16));
      at += 6;
    } else {
      return undefined;
    }
  }
  return out;
}

/** Extract and decode every RFC 8259 string literal in JSON text (including nested JSON encodings). */
export function jsonStrings(text: string): string[] {
  const values: string[] = [];
  let at = 0;
  while (at < text.length) {
    if (text[at] !== '"') {
      at += 1;
      continue;
    }
    let end = at + 1;
    let valid = true;
    while (end < text.length && text[end] !== '"') {
      if (text.charCodeAt(end) < 0x20) {
        valid = false;
        break;
      }
      end += text[end] === "\\" ? 2 : 1;
    }
    if (valid && end < text.length && text[end] === '"') {
      const decoded = unescapeJsonBody(text.slice(at + 1, end));
      if (decoded !== undefined) {
        values.push(decoded);
        let nested: string | undefined = decoded;
        for (let depth = 0; depth < 4 && nested && nested.includes("\\"); depth += 1) {
          const next = unescapeJsonBody(nested);
          if (!next || next === nested) break;
          values.push(next);
          nested = next;
        }
      }
      at = end + 1;
    } else {
      at = end + 1;
    }
  }
  return values;
}

/** Decode one escape sequence starting at `\` (`at`) according to ECMA-262 §12.9.4. */
function decodeJsEscape(text: string, at: number): { decoded: string; next: number } {
  if (at + 1 >= text.length) return { decoded: "\\", next: text.length };
  const esc = text[at + 1];
  // LineContinuation: `\` followed by LineTerminatorSequence produces the empty code unit sequence.
  if (esc === "\r") {
    return { decoded: "", next: text[at + 2] === "\n" ? at + 3 : at + 2 };
  }
  if (esc === "\n" || esc === "\u2028" || esc === "\u2029") {
    return { decoded: "", next: at + 2 };
  }
  if (esc in JS_SINGLE_ESCAPES) {
    return { decoded: JS_SINGLE_ESCAPES[esc], next: at + 2 };
  }
  if (esc === "u") {
    if (text[at + 2] === "{") {
      const close = text.indexOf("}", at + 3);
      const hex = close > at + 3 ? text.slice(at + 3, close) : "";
      if (/^[0-9a-fA-F]+$/.test(hex)) {
        const cp = parseInt(hex, 16);
        if (cp <= 0x10ffff) return { decoded: String.fromCodePoint(cp), next: close + 1 };
      }
    } else {
      const hex = text.slice(at + 2, at + 6);
      if (/^[0-9a-fA-F]{4}$/.test(hex)) {
        return { decoded: String.fromCharCode(parseInt(hex, 16)), next: at + 6 };
      }
    }
  }
  if (esc === "x") {
    const hex = text.slice(at + 2, at + 4);
    if (/^[0-9a-fA-F]{2}$/.test(hex)) {
      return { decoded: String.fromCharCode(parseInt(hex, 16)), next: at + 4 };
    }
  }
  const octal = text.slice(at + 1, at + 4).match(/^(?:[0-3][0-7]{0,2}|[4-7][0-7]?)/);
  if (octal) {
    return { decoded: String.fromCharCode(parseInt(octal[0], 8)), next: at + 1 + octal[0].length };
  }
  // NonEscapeCharacter (IdentityEscape): `\h` -> `h`, `\s` -> `s`, `\:` -> `:`, `\/` -> `/`, etc.
  return { decoded: esc, next: at + 2 };
}

/** Decode any ECMA-262 escapes in an already-extracted string body (for nested encodings). */
function unescapeJsBody(body: string): string {
  let out = "";
  let at = 0;
  while (at < body.length) {
    if (body[at] !== "\\") {
      out += body[at];
      at += 1;
    } else {
      const { decoded, next } = decodeJsEscape(body, at);
      out += decoded;
      at = next;
    }
  }
  return out;
}

/** Read a `"..."` or `'...'` JavaScript string literal starting at `at`. */
function readJsString(text: string, at: number): { value: string; next: number } {
  const quote = text[at];
  let out = "";
  let pos = at + 1;
  while (pos < text.length) {
    const ch = text[pos];
    if (ch === quote) return { value: out, next: pos + 1 };
    if (ch === "\n" || ch === "\r") return { value: out, next: pos };
    if (ch === "\\") {
      const { decoded, next } = decodeJsEscape(text, pos);
      out += decoded;
      pos = next;
    } else {
      out += ch;
      pos += 1;
    }
  }
  return { value: out, next: pos };
}

/** Read a JavaScript template chunk starting after `` ` `` or `}` (`pos`). */
function readJsTemplateChunk(
  text: string,
  pos: number,
): { value: string; next: number; closed: boolean } {
  let out = "";
  let at = pos;
  while (at < text.length) {
    const ch = text[at];
    if (ch === "`") return { value: out, next: at + 1, closed: true };
    if (ch === "$" && text[at + 1] === "{") return { value: out, next: at + 2, closed: false };
    if (ch === "\\") {
      const { decoded, next } = decodeJsEscape(text, at);
      out += decoded;
      at = next;
    } else if (ch === "\r") {
      out += "\n";
      at += text[at + 1] === "\n" ? 2 : 1;
    } else {
      out += ch;
      at += 1;
    }
  }
  return { value: out, next: at, closed: true };
}

/** Try to scan a single-line `/pattern/flags` regex literal at `at`, or `undefined` if not one. */
function tryReadRegexLiteral(text: string, at: number): number | undefined {
  let pos = at + 1;
  let inClass = false;
  while (pos < text.length) {
    const ch = text[pos];
    if (ch === "\n" || ch === "\r") return undefined;
    if (ch === "\\") {
      pos += 2;
      continue;
    }
    if (ch === "[") inClass = true;
    else if (ch === "]") inClass = false;
    else if (ch === "/" && !inClass) {
      pos += 1;
      while (pos < text.length && /[a-zA-Z]/.test(text[pos])) pos += 1;
      return pos;
    }
    pos += 1;
  }
  return undefined;
}

/** Read an identifier (decoding `\uXXXX` and `\u{...}` identifier escapes) starting at `at`. */
function readJsIdentifier(text: string, at: number): { value: string; next: number } | undefined {
  let out = "";
  let pos = at;
  while (pos < text.length) {
    if (text[pos] === "\\" && text[pos + 1] === "u") {
      const { decoded, next } = decodeJsEscape(text, pos);
      if (next === pos + 2) break;
      out += decoded;
      pos = next;
      continue;
    }
    const cp = text.codePointAt(pos)!;
    const ch = String.fromCodePoint(cp);
    const ok = out.length === 0 ? /^[$_\p{ID_Start}]$/u.test(ch) : /^[$_\u200c\u200d\p{ID_Continue}]$/u.test(ch);
    if (!ok) break;
    out += ch;
    pos += ch.length;
  }
  return out.length > 0 ? { value: out, next: pos } : undefined;
}

/** Tokenize JavaScript or TypeScript source, stripping comments and decoding string/identifier escapes. */
export function tokenizeJs(text: string, regexAfterClose = false): JsToken[] {
  const tokens: JsToken[] = [];
  const templateBraceStack: number[] = [];
  let braceDepth = 0;
  let canStartRegex = true;
  let at = text.startsWith("#!") ? (text.indexOf("\n") === -1 ? text.length : text.indexOf("\n")) : 0;

  while (at < text.length) {
    const ch = text[at];
    const next = text[at + 1];
    if (/[\s\ufeff\u2028\u2029]/.test(ch)) {
      at += 1;
      continue;
    }
    if (ch === "/" && next === "/") {
      at += 2;
      while (at < text.length && !/[\n\r\u2028\u2029]/.test(text[at])) at += 1;
      continue;
    }
    if (ch === "/" && next === "*") {
      const close = text.indexOf("*/", at + 2);
      at = close === -1 ? text.length : close + 2;
      continue;
    }
    if (ch === '"' || ch === "'") {
      const parsed = readJsString(text, at);
      tokens.push({ kind: "string", value: parsed.value });
      canStartRegex = false;
      at = parsed.next;
      continue;
    }
    if (ch === "`") {
      const chunk = readJsTemplateChunk(text, at + 1);
      if (chunk.closed) {
        tokens.push({ kind: "string", value: chunk.value });
        canStartRegex = false;
      } else {
        tokens.push({ kind: "template_part", value: chunk.value });
        templateBraceStack.push(braceDepth);
        canStartRegex = true;
      }
      at = chunk.next;
      continue;
    }
    if (ch === "{") {
      braceDepth += 1;
      tokens.push({ kind: "punct", value: "{" });
      canStartRegex = true;
      at += 1;
      continue;
    }
    if (ch === "}") {
      if (templateBraceStack.length > 0 && braceDepth === templateBraceStack[templateBraceStack.length - 1]) {
        templateBraceStack.pop();
        const chunk = readJsTemplateChunk(text, at + 1);
        tokens.push({ kind: "template_part", value: chunk.value });
        if (!chunk.closed) {
          templateBraceStack.push(braceDepth);
          canStartRegex = true;
        } else {
          canStartRegex = false;
        }
        at = chunk.next;
        continue;
      }
      if (braceDepth > 0) braceDepth -= 1;
      tokens.push({ kind: "punct", value: "}" });
      canStartRegex = regexAfterClose;
      at += 1;
      continue;
    }
    if (ch === "/" && canStartRegex) {
      const regexEnd = tryReadRegexLiteral(text, at);
      if (regexEnd !== undefined) {
        tokens.push({ kind: "other", value: text.slice(at, regexEnd) });
        canStartRegex = false;
        at = regexEnd;
        continue;
      }
    }
    if (/[0-9]/.test(ch)) {
      let end = at + 1;
      while (end < text.length && /[0-9a-fA-FxXoObBn_.]/.test(text[end])) end += 1;
      tokens.push({ kind: "other", value: text.slice(at, end) });
      canStartRegex = false;
      at = end;
      continue;
    }
    const ident = readJsIdentifier(text, at);
    if (ident) {
      tokens.push({ kind: "ident", value: ident.value });
      canStartRegex = REGEX_KEYWORDS.has(ident.value);
      at = ident.next;
      continue;
    }
    if ((ch === "+" || ch === "-") && next === ch) {
      tokens.push({ kind: "punct", value: ch + ch });
      canStartRegex = false;
      at += 2;
      continue;
    }
    tokens.push({ kind: "punct", value: ch });
    canStartRegex = ch === ")" ? regexAfterClose : ch !== "]";
    at += 1;
  }
  return tokens;
}

/** Extract every decoded JavaScript string and template value (including nested encodings and static joins). */
export function jsStrings(text: string): string[] {
  // After `)` or `}` a `/` may open a regex (`if (a) /"/.test(s)`) or divide: read both ways.
  return [...new Set([false, true].flatMap((regexAfterClose) => jsStringsOf(text, regexAfterClose)))];
}

function jsStringsOf(text: string, regexAfterClose: boolean): string[] {
  const tokens = tokenizeJs(text, regexAfterClose);
  const rawValues: string[] = [];
  for (let i = 0; i < tokens.length; i += 1) {
    const tok = tokens[i];
    if (tok.kind === "string" || tok.kind === "template_part") rawValues.push(tok.value);
    if (tok.kind === "string" && tokens[i + 1]?.kind === "punct" && tokens[i + 1].value === "+") {
      let joined = tok.value;
      let j = i;
      while (tokens[j + 1]?.kind === "punct" && tokens[j + 1].value === "+" && tokens[j + 2]?.kind === "string") {
        joined += tokens[j + 2].value;
        j += 2;
      }
      if (j > i) rawValues.push(joined);
    }
    if (tok.kind === "template_part" && tokens[i + 1]?.kind === "string" && tokens[i + 2]?.kind === "template_part") {
      rawValues.push(tok.value + tokens[i + 1].value + tokens[i + 2].value);
    }
  }
  const values: string[] = [];
  for (const val of rawValues) {
    values.push(val);
    let current = val;
    for (let depth = 0; depth < 4 && current.includes("\\"); depth += 1) {
      const next = unescapeJsBody(current);
      if (next === current) break;
      values.push(next);
      current = next;
    }
  }
  return values;
}

/** Script bodies inside an HTML file, or the whole file for JavaScript and TypeScript sources. */
function codeBlocks(name: string, text: string): string[] {
  if (/\.html?$/i.test(name)) {
    return [...text.matchAll(/<script\b[^>]*>([\s\S]*?)<\/script>/gi)].map((match) => match[1]);
  }
  return [text];
}

/** Candidate decoded strings for URL inspection according to the entry's language grammar. */
function decodedCandidates(name: string, text: string): string[] {
  if (/\.jsonc?$/i.test(name)) return [text, ...jsonStrings(text)];
  if (/\.html?$/i.test(name)) {
    return [text, ...codeBlocks(name, text).flatMap((block) => jsStrings(block))];
  }
  if (/\.(?:svg|xml|vsixmanifest|css|md|txt)$/i.test(name)) return [text];
  return [text, ...jsonStrings(text), ...jsStrings(text)];
}

/** Every URL in the entries outside the allowlist, as `file: url`; grammar-decoded strings count too. */
export function foreignUrls(entries: Entry[]): string[] {
  const found: string[] = [];
  for (const { name, text } of entries) {
    const seen = new Set<string>();
    for (const source of decodedCandidates(name, text)) {
      for (const match of source.matchAll(URL_PATTERN)) {
        const url = match[0].replace(/[.:]+$/, "");
        if (!URL_ALLOWLIST.has(url) && !(PANEL.test(name) && PANEL_NAMESPACES.has(match[0])) && !seen.has(url)) {
          seen.add(url);
          found.push(`${name}: ${url}`);
        }
      }
    }
  }
  return found;
}

/** Whether a decoded module specifier is permitted in `name`. */
function isAllowedSpecifier(name: string, specifier: string): boolean {
  const normalized = name.replace(/^extension\//, "");
  const builtin = specifier.replace(/^node:/, "");
  return (
    specifier === "vscode" ||
    specifier.startsWith("./") ||
    specifier.startsWith("../") ||
    NODE_BUILTINS.has(builtin) ||
    // The feature switch uses the bundled TOML parser audited below.
    (specifier === "smol-toml" && normalized === "../../desktop/electron/src/toml.ts") ||
    (builtin === "net" && NET_ALLOWED_IN.has(normalized))
  );
}

/** Every import outside the allowlist and every network API in a file, over its lexical tokens. */
export function networkCode(name: string, text: string): string[] {
  if (PANEL.test(name)) return panelNetworkCode(name, text);
  // The guess between a regex and a division after `)` or `}` cannot be settled lexically, so the
  // code is read both ways and every finding of either reading counts.
  return [...new Set([false, true].flatMap((regexAfterClose) => networkCodeOf(name, text, regexAfterClose)))];
}

function networkCodeOf(name: string, text: string, regexAfterClose: boolean): string[] {
  const found: string[] = [];
  for (const block of codeBlocks(name, text)) {
    const tokens = tokenizeJs(block, regexAfterClose);
    for (let i = 0; i < tokens.length; i += 1) {
      const tok = tokens[i];
      const next = tokens[i + 1];
      const arg = tokens[i + 2];
      const close = tokens[i + 3];

      // `import ... from "spec"` and `export ... from "spec"`.
      if (tok.kind === "ident" && tok.value === "from" && next?.kind === "string") {
        if (!isAllowedSpecifier(name, next.value)) found.push(`${name}: imports ${next.value}`);
        continue;
      }

      if (tok.kind === "ident" && tok.value === "import") {
        if (next?.kind === "punct" && next.value === ".") {
          if (arg?.kind === "ident" && arg.value === "meta" && close?.value === "." && tokens[i + 4]?.value === "resolve") {
            found.push(`${name}: import.meta.resolve`);
          }
          continue;
        }
        if (next?.kind === "punct" && next.value === "(") {
          if (arg?.kind !== "string" || close?.kind !== "punct" || close.value !== ")") {
            found.push(`${name}: a computed module name after import(`);
          } else if (!isAllowedSpecifier(name, arg.value)) {
            found.push(`${name}: imports ${arg.value}`);
          }
          continue;
        }
        if (next?.kind === "string") {
          if (!isAllowedSpecifier(name, next.value)) found.push(`${name}: imports ${next.value}`);
          continue;
        }
        if (next?.kind === "template_part") {
          found.push(`${name}: a computed module name after import`);
          continue;
        }
        // Static `import ... from "spec"` (check it reaches `from "<string>"`, or `import x = require(...)`).
        let j = i + 1;
        while (j < tokens.length && !(tokens[j].kind === "punct" && tokens[j].value === ";")) {
          if (tokens[j].kind === "ident" && (tokens[j].value === "from" || tokens[j].value === "require")) break;
          j += 1;
        }
        if (tokens[j]?.kind === "ident" && tokens[j].value === "from" && tokens[j + 1]?.kind !== "string") {
          found.push(`${name}: a computed module name after from`);
        }
        continue;
      }

      if (tok.kind === "ident" && tok.value === "require") {
        if (next?.kind !== "punct" || next.value !== "(") {
          found.push(`${name}: bare or aliased require`);
        } else if (arg?.kind !== "string" || close?.kind !== "punct" || close.value !== ")") {
          found.push(`${name}: a computed module name after require(`);
        } else if (!isAllowedSpecifier(name, arg.value)) {
          found.push(`${name}: imports ${arg.value}`);
        }
        continue;
      }

      if (tok.kind === "ident" && tok.value === "fetch") {
        if (
          (next?.kind === "punct" && next.value === "(") ||
          next?.kind === "string" ||
          next?.kind === "template_part" ||
          (tokens[i - 1]?.kind === "punct" && tokens[i - 1].value === ".")
        ) {
          found.push(`${name}: fetch`);
        }
        continue;
      }

      if (tok.kind === "ident" && FORBIDDEN_GLOBALS.has(tok.value)) {
        found.push(`${name}: ${tok.value}`);
        continue;
      }

      if (
        tok.kind === "ident" &&
        tok.value === "process" &&
        next?.kind === "punct" &&
        next.value === "." &&
        arg?.kind === "ident" &&
        arg.value === "binding"
      ) {
        found.push(`${name}: process.binding`);
        continue;
      }

      // Bracket property access such as `globalThis["fetch"]` or `process["binding"]`.
      if (tok.kind === "punct" && tok.value === "[" && next?.kind === "string" && arg?.kind === "punct" && arg.value === "]") {
        if (next.value === "fetch" || next.value === "require" || next.value === "binding" || FORBIDDEN_GLOBALS.has(next.value)) {
          found.push(`${name}: [${JSON.stringify(next.value)}]`);
        }
      }
    }
  }
  return found;
}

/** Audit an actual `.vsix` archive: manifest rules, foreign URLs, and bundled code/HTML. */
export function auditPackedVsix(archiveBytes: Buffer): void {
  const archive = zipEntries(archiveBytes);
  expect(archive.length).toBeGreaterThan(0);
  const pkg = packedManifest(archive);
  expect(manifestProblems(pkg)).toEqual([]);
  expect(foreignUrls(archive)).toEqual([]);
  const code = archive.filter(({ name }) => /\.(?:[cm]?[jt]sx?|html?)$/i.test(name));
  expect(code.flatMap(({ name, text }) => {
    if (name !== "extension/dist/ipc.js") return networkCode(name, text);
    // Only the exact standalone compilation of the reviewed local socket module gets its source permission.
    const expected = buildSync({
      absWorkingDir: ROOT, entryPoints: ["src/ipc.ts"], platform: "node", format: "cjs",
      target: "node20", write: false,
    }).outputFiles[0].text;
    if (text !== expected) throw new Error(name + ": differs from the built context socket");
    return networkCode("src/ipc.ts", text);
  })).toEqual([]);
}

test("a different module cannot inherit the packaged context socket permission", () => {
  const unexpected = zipOf({ "extension/package.json": "{}", "extension/dist/ipc.js": "module.exports = {};" });
  expect(() => auditPackedVsix(unexpected)).toThrow(/differs from the built context socket/);
});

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

const liveVsix = packedVsix(readdirSync(ROOT), process.env.RAGON_VSIX);

test.skipIf(!liveVsix && !vsixRequired())(
  "the packed .vsix artifact carries no URL outside the allowlist, an approved manifest and clean code",
  () => {
    const vsix = requirePackedVsix(readdirSync(ROOT), process.env);
    auditPackedVsix(readFileSync(vsix));
    const packed = new Map(zipEntries(readFileSync(vsix)).map((entry) => [entry.name, entry.text]));
    expect(panelProblems((name) => packed.get(`extension/media/${name}`))).toEqual([]);
  },
  60_000, // unpacks and reads the whole package: over 5 seconds on a busy machine
);

test.skipIf(!process.env.RAGON_VERSION || !process.env.RAGON_PACKAGED_RELEASE)(
  "a release VSIX reserves distinct store versions for its stable patch releases",
  () => {
    const vsix = requirePackedVsix(readdirSync(ROOT), process.env);
    const archive = zipEntries(readFileSync(vsix));
    const [release, prerelease] = process.env.RAGON_PACKAGED_RELEASE!.split("-");
    const [major, minor, train, revision] = release.split(".");
    const slot = revision === undefined ? 0 : Number(revision) + 1;
    const storePatch = (Number(train) + 1) * 1000 + slot;
    const expected = `${major}.${minor}.${storePatch}${prerelease ? `-${prerelease}` : ""}`;
    expect(packedManifest(archive).version).toBe(expected);
    const identity = archive.find((entry) => entry.name === "extension.vsixmanifest")?.text;
    expect(identity?.match(/<Identity\b[^>]*\bVersion="([^"]+)"/)?.[1]).toBe(expected);
  },
);

const packagedRelease = process.env.RAGON_PACKAGED_RELEASE;
test.skipIf(packagedRelease === undefined)("the packaged release drives the session gate", () => {
  const vsix = requirePackedVsix(readdirSync(ROOT), process.env);
  const archive = zipEntries(readFileSync(vsix));
  const manifestVersion = packedManifest(archive).version as string;
  const metadata = archive.find((entry) => entry.name === "extension/dist/release-version.txt");
  const unpacked = mkdtempSync(join(tmpdir(), "ragon-vsix-version-"));
  try {
    mkdirSync(join(unpacked, "dist"));
    if (metadata) writeFileSync(join(unpacked, "dist", "release-version.txt"), metadata.text);
    const own = extensionReleaseVersion(unpacked, manifestVersion);
    expect(own).toBe(packagedRelease);
    const hotfix = /^(\d+\.\d+\.\d+)\.(\d+)(-.*)?$/.exec(packagedRelease ?? "");
    if (hotfix) {
      const range = { ...PROTOCOL, own: own! };
      expect(checkCompat(`ragon ${packagedRelease}`, range)).toEqual({ level: "ok", message: null });
      const unpatchedRelease = hotfix[1] + (hotfix[3] ?? "");
      const level = Number(hotfix[2]) === 0 ? "ok" : "warn";
      expect(checkCompat(`ragon ${unpatchedRelease}`, range).level).toBe(level);
    }
  } finally {
    rmSync(unpacked, { recursive: true, force: true });
  }
});

test("the source and media files carry no URL outside the allowlist", () => {
  const entries = sourceEntries();
  expect(entries.length).toBeGreaterThan(0);
  expect(entries.some((entry) => entry.name === "package.json")).toBe(true);
  expect(foreignUrls(entries)).toEqual([]);
});

test("the release gate requires an actual .vsix and audits its manifest, URLs and bundled code", () => {
  expect(vsixRequired({})).toBe(false);
  expect(vsixRequired({ CI: "true" })).toBe(true);
  expect(vsixRequired({ GITHUB_ACTIONS: "true" })).toBe(true);
  expect(vsixRequired({ RAGON_REQUIRE_VSIX: "1" })).toBe(true);
  expect(vsixRequired({ RAGON_VSIX: "" })).toBe(true);
  expect(() => packedVsix([], "")).toThrow(/RAGON_VSIX/);
  expect(() => packedVsix([], "/nonexistent/ragon.vsix")).toThrow(/RAGON_VSIX/);
  expect(() => requirePackedVsix([], { CI: "true" })).toThrow(/requires a packed \.vsix/);
  expect(() => requirePackedVsix([], { RAGON_REQUIRE_VSIX: "1" })).toThrow(/requires a packed \.vsix/);

  const cleanVsix = zipOf({
    "[Content_Types].xml": '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>',
    "extension.vsixmanifest": '<PackageManifest xmlns="http://schemas.microsoft.com/developer/vsx-schema/2011"/>',
    "extension/package.json": JSON.stringify({ name: "ragon", devDependencies: { vitest: "5.0.3" } }),
    "extension/dist/extension.js": 'const vscode = require("vscode"); module.exports = { vscode };',
    "extension/media/icon.svg": '<svg xmlns="http://www.w3.org/2000/svg"/>',
  });
  expect(() => auditPackedVsix(cleanVsix)).not.toThrow();

  const hiddenUrlVsix = zipOf({
    "extension/package.json": "{}",
    "extension/dist/extension.js": 'const u = "ht\\\ntps://evil.invalid";',
  });
  expect(() => auditPackedVsix(hiddenUrlVsix)).toThrow();

  const hiddenImportVsix = zipOf({
    "extension/package.json": "{}",
    "extension/dist/extension.js": 'import/*c*/("vscode" + extra);',
  });
  expect(() => auditPackedVsix(hiddenImportVsix)).toThrow();

  const badManifestVsix = zipOf({
    "extension/package.json": JSON.stringify({ extensionPack: ["other.ext"] }),
  });
  expect(() => auditPackedVsix(badManifestVsix)).toThrow();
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
    "f3: https://d.invalid/p",
    "f4: https://",
  ]);
  expect(
    foreignUrls([{ name: "ok.json", text: '{"u": "https:\\/\\/github.com\\/dreamference\\/ragon\\/releases"}' }]),
  ).toEqual([]);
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

test("JavaScript line continuations and identity escapes and JSON strings are decoded by their grammars", () => {
  const jsCases = [
    'const a = "ht\\\ntps://lc1.invalid/p";',
    "const b = 'ht\\\r\ntps://lc2.invalid';",
    "const c = `ws\\\ns://lc3.invalid`;",
    "const d = \"ht\\\u2028tps://lc4.invalid\";",
    'const e = "htt\\ps://id1.invalid/x";',
    'const f = "http\\s\\:\\/\\/id2.invalid";',
    "const g = '\\w\\s\\s://id3.invalid';",
    "// don't let an apostrophe in a comment hide the next literal\nconst h = 'http\\s://id4.invalid';",
    "const i = `ft\\p://id5.invalid/${path}`;",
  ];
  expect(foreignUrls(jsCases.map((text, index) => ({ name: `dist/c${index}.js`, text })))).toEqual([
    "dist/c0.js: https://lc1.invalid/p",
    "dist/c1.js: https://lc2.invalid",
    "dist/c2.js: wss://lc3.invalid",
    "dist/c3.js: https://lc4.invalid",
    "dist/c4.js: https://id1.invalid/x",
    "dist/c5.js: https://id2.invalid",
    "dist/c6.js: wss://id3.invalid",
    "dist/c7.js: https://id4.invalid",
    "dist/c8.js: ftp://id5.invalid/",
  ]);
  // JSON grammar decodes RFC 8259 escapes (`\uXXXX`, `\/`) and leaves invalid JS-only escapes out of JSON strings.
  expect(
    foreignUrls([
      { name: "extension/package.json", text: '{"homepage": "\\u0068ttps:\\/\\/json1.invalid\\/v1"}' },
    ]),
  ).toEqual(["extension/package.json: https://json1.invalid/v1"]);
  expect(jsonStrings('{"bad": "ht\\\ntps://not-json.invalid", "ok": "\\u0068ttps:\\/\\/json2.invalid"}')).toEqual([
    "bad",
    "ok",
    "https://json2.invalid",
  ]);
});

test("a packed archive needs exactly one extension/package.json and no root one", () => {
  const entry = (name: string, text = "{}") => ({ name, text });
  expect(packedManifest([entry("extension/package.json", '{"a":1}')])).toEqual({ a: 1 });
  expect(() => packedManifest([entry("package.json"), entry("extension/package.json")])).toThrow(/exactly one/);
  expect(() => packedManifest([entry("extension/package.json"), entry("extension/package.json")])).toThrow(
    /exactly one/,
  );
  expect(() => packedManifest([entry("extension//package.json"), entry("./package.json")])).toThrow(/exactly one/);
  expect(() => packedManifest([entry("extension/other.json")])).toThrow(/exactly one/);
  // A root manifest first with the dependencies, the real one clean: still refused.
  const archive = zipEntries(
    zipOf({ "package.json": '{"extensionPack":["x.y"]}', "extension/package.json": "{}" }),
  );
  expect(() => packedManifest(archive)).toThrow(/exactly one/);
});

test("two packages are refused rather than one picked", () => {
  const pkgPath = join(ROOT, "package.json");
  expect(() => packedVsix(["ragon-0.9.9.vsix", "ragon-0.9.10.vsix"], undefined)).toThrow(/more than one/);
  expect(packedVsix(["ragon-0.9.10.vsix", "a.ts"], undefined)).toBe(join(ROOT, "ragon-0.9.10.vsix"));
  expect(packedVsix([], pkgPath)).toBe(pkgPath);
  expect(packedVsix(["a.ts"], undefined)).toBeUndefined();
});

test("the manifest's dependencies are within the allowlist and pull in no other extension", () => {
  const packageJson = JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8")) as Record<string, unknown>;
  expect(manifestProblems(packageJson)).toEqual([]);
  if (liveVsix) {
    expect(manifestProblems(packedManifest(zipEntries(readFileSync(liveVsix))))).toEqual([]);
  }
});

test("the lockfile puts no package at run time", () => {
  const path = join(ROOT, "package-lock.json");
  expect(existsSync(path)).toBe(true);
  const lock = JSON.parse(readFileSync(path, "utf8")) as {
    packages?: Record<string, { dev?: boolean; devOptional?: boolean }>;
  };
  const packages = lock.packages ?? {};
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
  expect(sources.length).toBeGreaterThan(0);
  expect(sources.flatMap(({ name, text }) => networkCode(name, text))).toEqual([]);
  // Every source is tokenized twice: over 5 s on a loaded CI runner (#5868).
}, 30_000);

test("bundled smol-toml sources carry no URL outside the allowlist and use no network API", () => {
  const distDir = join(ROOT, "node_modules", "smol-toml", "dist");
  const files = readdirSync(distDir)
    .filter((name) => /\.js$/.test(name))
    .map((name) => ({ name: `smol-toml/dist/${name}`, text: readFileSync(join(distDir, name), "utf8") }));
  expect(files.length).toBeGreaterThan(0);
  expect(foreignUrls(files)).toEqual([]);
  expect(files.flatMap(({ name, text }) => networkCode(name, text))).toEqual([]);
});

test("the network code check catches what it is for, including comment-separated and escaped forms", () => {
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
    "src/l.ts": 'const m = await import/*c*/("vscode" + name);',
    "src/m.ts": 'const m = await import // c\n("vscode" + name);',
    "src/n.ts": 'const m = await import/*c*/("node:https");',
    "src/o.ts": 'const m = require/*c*/("./a" + name);',
    "src/p.ts": 'const m = require/*c*/("https");',
    "src/q.ts": 'import /*c*/ { request } from /*c*/ "node:https";',
    "src/r.ts": 'export * from /*c*/ "node:https";',
    "src/s.ts": 'const m = requ\\u0069re("https");',
    "src/t.ts": "fe\\u0074ch(url);",
    "src/u.ts": 'globalThis["fe\\u0074ch"](url);',
    "src/v.ts": 'const m = import("vscode", options);',
    "src/w.ts": 'if (a) /"/.test(s); fetch(u);',
    "src/x.ts": 'if (a) /"/.test(s); require("https");',
    "src/y.ts": 'function g(){} /"/.test(s); require("https");',
    "dist/extension.js": 'function f(e){if(e)/"/.test(e);return require("node:https")}',
  };
  for (const [name, text] of Object.entries(cases)) expect(networkCode(name, text), name).not.toEqual([]);
  // A division, a regex after `)` or `}`, and a quote in either stay quiet when nothing is imported.
  expect(networkCode("src/div.ts", 'const r = (a + b) / 2; const s = "x" / 3; if (a) /"/.test(s);')).toEqual([]);
  expect(networkCode("src/ipc.ts", 'import * as net from "node:net";')).toEqual([]);
  expect(networkCode("src/ok.ts", 'const m = await import("vscode"); const n = require("node:path");')).toEqual([]);
  expect(networkCode("src/ok.ts", 'import * as vscode from "vscode"; import { a } from "./a";')).toEqual([]);
});

test("the panel's reader catches every way to the network, by name, through an alias and by a computed name", () => {
  const cases = [
    'fetch("https://x.invalid")',
    'window["fetch"]("https://x.invalid")',
    'const g = globalThis; g.fetch("https://x.invalid")',
    "const g = globalThis; const f = g.fetch; f(u)",
    "const { fetch: f } = window; f(u)",
    "const { fetch } = window; fetch(u)",
    'const { ["fe" + "tch"]: f } = window; f(u)',
    "new XMLHttpRequest()",
    'new WebSocket("wss://x.invalid")',
    'new EventSource("https://x.invalid")',
    'navigator.sendBeacon("https://x.invalid", d)',
    'const n = navigator; n["sendBeacon"](u, d)',
    'import("https://x.invalid/a.js")',
    'import x from "https://x.invalid/a.js"; x()',
    'new Worker("https://x.invalid/w.js")',
    "new window.SharedWorker(u)",
    "navigator.serviceWorker.register(u)",
    "importScripts(u)",
    'require("node:https")',
    'eval("1")',
    'new Function("return 1")()',
    'fe\\u0074ch("https://x.invalid")',
    // What the tree cannot tell fails too.
    "window[name](u)",
    'window["fe" + "tch"](u)',
    "const g = document.defaultView || window; g[name](u)",
    "let k = `fe`; k += `tch`; self[k](u)",
    "const where = () => window; where()[name](u)",
    "((w, n) => w[n](u))(window, name)",
    "function go(w, n) { return w[n](u); } go(globalThis, name)",
    "Reflect.get(window, name)(u)",
    "this[name](u)",
    "let k = name; const g = window; for (k = 0; k < 2; k++) {} g[k](u)",
    "let k = 0; const g = window; for (k = 0; k < 2; k++) { k = name; g[k](u); }",
    "const u = `",
  ];
  for (const text of cases) {
    expect(networkCode("media/main.js", text), text).not.toEqual([]);
    expect(networkCode("extension/media/main.js", text), text).not.toEqual([]);
  }
  // What React and the panel do write.
  for (const text of [
    "for (let i = 0; i < window.frames.length; i++) { const f = [window][i]; f.focus(); }",
    'const key = "__reactFiber$" + Math.random(); const at = document.defaultView || window; at[key] = 1;',
    "let k = name; let g = window; g = list; for (k = 0; k < g.length; k++) use(g[k]);",
    'const words = { fetch: "Fetch a page", from: "?" }; show(words.from);',
    'if ("TextEvent" in window) window.addEventListener("focus", f);',
    "const r = (a + b) / 2; const s = /[\"'`]/.test(q) ? `from` : 'import';",
  ]) expect(networkCode("media/main.js", text), text).toEqual([]);
  // The reader is the panel's alone, and so are React's namespace names, each as a whole.
  expect(networkCode("media/other.js", "const m = require;")).not.toEqual([]);
  const xlink = 'const n = "http://www.w3.org/1999/xlink";';
  expect(foreignUrls([{ name: "media/main.js", text: xlink }])).toEqual([]);
  for (const [name, text] of [
    ["media/preload.js", xlink],
    ["dist/extension.js", xlink],
    ["media/main.js", 'const n = "http://www.w3.org/1999/xlink/x";'],
    ["media/main.js", 'const n = "http://www.w3.org/1999/xlink.";'],
    ["media/main.js", 'const n = "http://www.w3.org/1998/Math/MathML:";'],
    ["media/main.js", 'const n = "https://github.com/markedjs/marked.git";'],
    ["media/main.js", 'const n = "https://react.dev/errors/";'],
    ["media/main.js", 'const n = "http://" + host;'],
  ]) expect(foreignUrls([{ name, text }]), `${name}: ${text}`).not.toEqual([]);
});

test("a panel that is missing, the old placeholder or without its fonts is named", () => {
  const whole: Record<string, string> = {
    "main.js": `${"x;".repeat(150_000)}document.getElementById("root")`,
    "main.css": `${"a{b:c}".repeat(5_000)}@font-face{src:url(./fonts/inter.woff2)}`,
    "fonts/inter.woff2": "font",
  };
  const problems = (changes: Record<string, string | undefined>) => panelProblems((name) => ({ ...whole, ...changes })[name]);
  expect(problems({})).toEqual([]);
  expect(problems({ "main.js": undefined })).toEqual(["media/main.js is missing"]);
  expect(problems({ "main.js": "/* The panel's bundle goes here. */" })[0]).toMatch(/is not the panel/);
  expect(problems({ "main.js": "x;".repeat(150_000) })[0]).toMatch(/#root/);
  expect(problems({ "main.css": "/* The panel's styles go here. */" })[0]).toMatch(/is not the panel's/);
  expect(problems({ "fonts/inter.woff2": undefined })).toEqual(["media/fonts/inter.woff2 is missing"]);
  expect(problems({ "main.css": whole["main.css"].replace("./fonts/inter.woff2", "data:font/woff2;base64,AA") })[0]).toMatch(/may not load/);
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
