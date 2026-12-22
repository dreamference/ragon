// Browser Use Work cards, screenshot thumbnails and approval cards
// (specs/DREAMFERENCE_RAGON_BROWSER_USE.md §§4.2, 5.1, 6.3, 7.1, 7.2, 8.1, 10.2, 10.3, 12.4 BU26).
// Pure: no DOM, no network.

import { elicitationAnswer, elicitationFields } from "./elicitation";
import type { ThreadItem } from "./protocol/v2/ThreadItem";
import type { TurnView } from "./store";
import { PART_CAP, jsonText, took } from "./toolitems";

export type McpToolCallItem = Extract<ThreadItem, { type: "mcpToolCall" }>;

export type BrowserMode = "own" | "clean";

export interface BrowserModeState {
  mode: BrowserMode;
  fallbackNotice: string | null;
}

export interface BrowserToolDescriptor {
  tool: string;
  verb: string;
  label: string;
  pageChanging: boolean;
  allowsThumbnail: boolean;
}

export interface UntrustedPageFrame {
  origin: string | null;
  url: string | null;
  title: string | null;
  maxTokens: number | null;
  truncated: boolean;
  elements: number;
  tokens: number;
  isSnapshot: boolean;
  /** Escaped/plain text from inside `<page ... untrusted>`; never render as HTML or Markdown. */
  body: string;
  rawFrameBody: string;
}

export interface BrowserScreenshotRef {
  /** Validated `data:image/png;base64,...` inline URL, or null when only a local path is present. */
  dataUrl: string | null;
  /** Vetted `$CODEX_HOME/browser/shots/<bucket>/<n>.png` path, or null. */
  shotPath: string | null;
}

export interface BrowserFoldSection {
  title: string;
  text: string;
}

export interface BrowserCardView {
  tool: string;
  verb: string;
  label: string;
  origin: string | null;
  pageTitle: string | null;
  mode: BrowserMode;
  modeBadge: "your browser" | "clean browser";
  fallbackNotice: string | null;
  snapshotSummary: string | null;
  statusText: string | null;
  state: string | null;
  failed: boolean;
  pageChanging: boolean;
  screenshot: BrowserScreenshotRef | null;
  /** Folded sections (closed by default so raw snapshots and page text never flood the stream). */
  folds: BrowserFoldSection[];
}

export type BrowserApprovalCategory =
  | "origin"
  | "carry-over"
  | "submit"
  | "purchase"
  | "send"
  | "delete"
  | "grant access"
  | "download"
  | "hand-off"
  | "browser";

export type BrowserApprovalTone = "normal" | "warn" | "danger";

export interface BrowserElicitationChoice {
  value: string;
  label: string;
  title: string;
  safeDefault: boolean;
}

export interface BrowserElicitationView {
  kind: "approval" | "handoff" | "invalid";
  heading: string;
  category: BrowserApprovalCategory;
  tone: BrowserApprovalTone;
  origin: string | null;
  message: string;
  fieldsText: string | null;
  defaultDecision: "deny" | "cancel";
  choices: BrowserElicitationChoice[];
}

/** All 16 browser tools from §4.2, in spec order. */
export const BROWSER_TOOL_NAMES = [
  "browser_open",
  "browser_back",
  "browser_snapshot",
  "browser_find",
  "browser_read",
  "browser_click",
  "browser_type",
  "browser_fill_form",
  "browser_select",
  "browser_press",
  "browser_wait_for",
  "browser_tabs",
  "browser_screenshot",
  "browser_console",
  "browser_handoff",
  "browser_close",
] as const;

const BROWSER_SERVERS = new Set(["ragon_browser", "ragon-browser"]);

const SNAPSHOT_TOOLS = new Set([
  "browser_open",
  "browser_back",
  "browser_snapshot",
  "browser_find",
  "browser_wait_for",
  "browser_click",
  "browser_type",
  "browser_fill_form",
  "browser_select",
  "browser_press",
]);

/** Max decoded PNG size accepted from MCP results or `fs/readFile` (matches BU8's 24 MiB cap). */
export const MAX_SCREENSHOT_BYTES = 24 * 1024 * 1024;
const MAX_BASE64_CHARS = Math.ceil((MAX_SCREENSHOT_BYTES * 4) / 3) + 16;
const PNG_MAGIC = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] as const;

type Json = Record<string, unknown>;
const isObject = (value: unknown): value is Json => typeof value === "object" && value !== null && !Array.isArray(value);

/** Strip ASCII control characters (except `\n`/`\t` where allowed) and Unicode bidi overrides. */
export function stripControlAndBidi(input: string, allowNewlines = false): string {
  let out = "";
  for (const ch of input) {
    const code = ch.codePointAt(0) ?? 0;
    if (
      (code >= 0x202a && code <= 0x202e) ||
      (code >= 0x2066 && code <= 0x2069) ||
      code === 0x200e ||
      code === 0x200f ||
      code === 0x061c ||
      code === 0x7f
    ) {
      continue;
    }
    if (code < 0x20) {
      if (allowNewlines && (ch === "\n" || ch === "\t")) out += ch;
      else if (ch === "\r") continue;
      else out += " ";
      continue;
    }
    out += ch;
  }
  return out;
}

function clip(text: string, maxChars: number): string {
  const clean = stripControlAndBidi(text, false).replace(/\s+/g, " ").trim();
  return clean.length > maxChars ? `${clean.slice(0, maxChars - 1)}…` : clean;
}

function capped(text: string): string {
  const safe = stripControlAndBidi(text, true);
  return safe.length > PART_CAP
    ? `${safe.slice(0, PART_CAP)}\n… (${(safe.length - PART_CAP).toLocaleString("en-US")} more characters)`
    : safe;
}

/** True when `server` names Ragon's browser MCP server (`ragon_browser` or `ragon-browser`). */
export function isBrowserServer(server: unknown): boolean {
  return typeof server === "string" && BROWSER_SERVERS.has(server);
}

/** True when `item` is a `ragon_browser` (`browser_*`) MCP tool call. */
export function isBrowserToolCall(item: ThreadItem): item is McpToolCallItem {
  return item.type === "mcpToolCall" && isBrowserServer(item.server) && item.tool.startsWith("browser_");
}

/** Extract a safe displayable origin (`https://shop.example`, `file://`, `about:blank`) from a URL string. */
export function originFromUrl(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = stripControlAndBidi(raw, false).trim();
  if (!trimmed) return null;
  if (trimmed === "about:blank") return "about:blank";
  if (/^file:\/\//i.test(trimmed)) return "file://";
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") return parsed.origin;
    if (parsed.protocol === "file:") return "file://";
  } catch {
    // Not a full URL; fall through.
  }
  return null;
}

function compactUrlLabel(raw: string): string {
  const clean = stripControlAndBidi(raw, false).trim();
  if (clean === "about:blank") return "about:blank";
  try {
    const parsed = new URL(clean);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") {
      const pathPart = parsed.pathname === "/" && !parsed.search ? "" : `${parsed.pathname}${parsed.search}`;
      return clip(`${parsed.host}${pathPart}`, 64);
    }
    if (parsed.protocol === "file:") {
      const name = parsed.pathname.split("/").filter(Boolean).pop();
      return name ? `file://${clip(name, 48)}` : "file://";
    }
  } catch {
    // Fall back to clipped raw input.
  }
  return clip(clean, 64);
}

/** Action verb, human summary, and thumbnail eligibility for all 16 `browser_*` tools (§4.2, §10.3). */
export function describeBrowserTool(tool: string, rawArgs: unknown): BrowserToolDescriptor {
  const args = isObject(rawArgs) ? rawArgs : {};
  const str = (key: string): string | null => (typeof args[key] === "string" && args[key].trim() ? args[key] : null);
  const num = (key: string): number | null =>
    typeof args[key] === "number" && Number.isFinite(args[key]) ? args[key] : null;
  const bool = (key: string): boolean => args[key] === true;

  switch (tool) {
    case "browser_open": {
      const url = str("url");
      const newTab = bool("new_tab");
      const target = url ? compactUrlLabel(url) : "page";
      return {
        tool,
        verb: "open",
        label: newTab ? `Open ${target} in new tab` : `Open ${target}`,
        pageChanging: true,
        allowsThumbnail: true,
      };
    }
    case "browser_back":
      return { tool, verb: "back", label: "Go back", pageChanging: true, allowsThumbnail: true };
    case "browser_snapshot": {
      const maxTokens = num("max_tokens");
      return {
        tool,
        verb: "snapshot",
        label: maxTokens !== null ? `Inspect page (cap ${Math.round(maxTokens).toLocaleString("en-US")} tokens)` : "Inspect page",
        pageChanging: false,
        allowsThumbnail: false,
      };
    }
    case "browser_find": {
      const text = str("text");
      return {
        tool,
        verb: "find",
        label: text ? `Find "${clip(text, 56)}"` : "Find on page",
        pageChanging: false,
        allowsThumbnail: false,
      };
    }
    case "browser_read":
      return { tool, verb: "read", label: "Read page text", pageChanging: false, allowsThumbnail: false };
    case "browser_click": {
      const element = str("element");
      const ref = str("ref");
      return {
        tool,
        verb: "click",
        label: element ? `Click "${clip(element, 56)}"` : ref ? `Click ${clip(ref, 24)}` : "Click element",
        pageChanging: true,
        allowsThumbnail: true,
      };
    }
    case "browser_type": {
      const rawText = typeof args.text === "string" ? args.text : null;
      const submit = bool("submit");
      return {
        tool,
        verb: "type",
        label: rawText !== null ? `Type "${clip(rawText, 48)}"${submit ? " and submit" : ""}` : "Type text",
        pageChanging: true,
        allowsThumbnail: true,
      };
    }
    case "browser_fill_form": {
      const fields = Array.isArray(args.fields) ? args.fields : [];
      const count = fields.length;
      return {
        tool,
        verb: "fill form",
        label: count > 0 ? `Fill ${count} ${count === 1 ? "field" : "fields"}` : "Fill form",
        pageChanging: true,
        allowsThumbnail: true,
      };
    }
    case "browser_select": {
      const values = Array.isArray(args.values) ? args.values.filter((v): v is string => typeof v === "string") : [];
      const shown = values.slice(0, 3).map((v) => `"${clip(v, 28)}"`).join(", ");
      const extra = values.length > 3 ? ` (+${values.length - 3})` : "";
      return {
        tool,
        verb: "select",
        label: values.length > 0 ? `Select ${shown}${extra}` : "Select option",
        pageChanging: true,
        allowsThumbnail: true,
      };
    }
    case "browser_press": {
      const key = str("key");
      return {
        tool,
        verb: "press",
        label: key ? `Press ${clip(key, 28)}` : "Press key",
        pageChanging: true,
        allowsThumbnail: true,
      };
    }
    case "browser_wait_for": {
      const text = str("text");
      const gone = str("gone");
      const seconds = num("seconds");
      const label = text
        ? `Wait for "${clip(text, 48)}"`
        : gone
          ? `Wait for "${clip(gone, 48)}" to disappear`
          : seconds !== null
            ? `Wait ${seconds} s`
            : "Wait on page";
      return { tool, verb: "wait", label, pageChanging: false, allowsThumbnail: false };
    }
    case "browser_tabs": {
      const action = str("action");
      const index = num("index");
      if (action === "new") {
        return { tool, verb: "tabs", label: "Open new tab", pageChanging: true, allowsThumbnail: true };
      }
      if (action === "select") {
        return {
          tool,
          verb: "tabs",
          label: index !== null ? `Switch to tab ${index}` : "Switch tab",
          pageChanging: true,
          allowsThumbnail: true,
        };
      }
      if (action === "close") {
        return {
          tool,
          verb: "tabs",
          label: index !== null ? `Close tab ${index}` : "Close tab",
          pageChanging: true,
          allowsThumbnail: true,
        };
      }
      if (action === "list") {
        return { tool, verb: "tabs", label: "List tabs", pageChanging: false, allowsThumbnail: false };
      }
      return { tool, verb: "tabs", label: "Manage tabs", pageChanging: false, allowsThumbnail: false };
    }
    case "browser_screenshot": {
      const ref = str("ref");
      const fullPage = bool("full_page");
      return {
        tool,
        verb: "screenshot",
        label: ref ? `Screenshot ${clip(ref, 24)}` : fullPage ? "Full-page screenshot" : "Take screenshot",
        pageChanging: false,
        allowsThumbnail: true,
      };
    }
    case "browser_console": {
      const level = str("level");
      return {
        tool,
        verb: "console",
        label: level ? `Read console (${clip(level, 20)})` : "Read console",
        pageChanging: false,
        allowsThumbnail: false,
      };
    }
    case "browser_handoff": {
      const reason = str("reason");
      return {
        tool,
        verb: "hand-off",
        label: reason ? `Hand off: ${clip(reason, 56)}` : "Hand off to you",
        pageChanging: false,
        allowsThumbnail: true,
      };
    }
    case "browser_close":
      return { tool, verb: "close", label: "Close browser", pageChanging: false, allowsThumbnail: false };
    default: {
      const suffix = tool.replace(/^browser_/, "").replace(/_/g, " ").trim() || "action";
      return {
        tool,
        verb: suffix,
        label: `Browser ${clip(suffix, 40)}`,
        pageChanging: false,
        allowsThumbnail: false,
      };
    }
  }
}

function unescapeAttr(value: string): string {
  return value
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&amp;/g, "&");
}

function parseSnapshotHeaders(rawFrameBody: string, tool: string): {
  url: string | null;
  title: string | null;
  maxTokens: number | null;
  truncated: boolean;
  body: string;
  isSnapshot: boolean;
  elements: number;
  tokens: number;
} {
  const normalized = rawFrameBody.replace(/^\n/, "").replace(/\n$/, "");
  const lines = normalized.split("\n");
  let index = 0;
  let url: string | null = null;
  let title: string | null = null;
  let maxTokens: number | null = null;
  let truncated = false;

  // Header block emitted by `format_snapshot_frame` in `ragon-rs/browser/src/read_tools.rs`.
  while (index < lines.length) {
    const line = lines[index];
    if (line.startsWith("url: ") && url === null) {
      url = stripControlAndBidi(line.slice(5).trim(), false) || null;
      index += 1;
    } else if (line.startsWith("title: ") && title === null) {
      title = stripControlAndBidi(line.slice(7).trim(), false) || null;
      index += 1;
    } else if (line.startsWith("max_tokens: ") && maxTokens === null) {
      const parsed = Number.parseInt(line.slice(12).trim(), 10);
      if (Number.isFinite(parsed) && parsed > 0) maxTokens = parsed;
      index += 1;
    } else if (line === "truncated: true") {
      truncated = true;
      index += 1;
    } else {
      break;
    }
  }

  let body = normalized;
  if (maxTokens !== null || url !== null) {
    if (index < lines.length && lines[index] === "") index += 1;
    body = lines.slice(index).join("\n");
  }

  const refMatches = body.match(/\[ref=e\d+\]/g);
  const hasRefs = Boolean(refMatches && refMatches.length > 0);
  const isTabSelect = tool === "browser_tabs" && maxTokens !== null;
  const isSnapshot = SNAPSHOT_TOOLS.has(tool) || isTabSelect || maxTokens !== null || hasRefs;

  const trimmedForTokens = body.replace(/\n?\[truncated at \d+ tokens\]\s*$/, "");
  if (/\[truncated at \d+ tokens\]/.test(body)) truncated = true;
  const tokens = trimmedForTokens ? new TextEncoder().encode(trimmedForTokens).length : 0;
  let elements = refMatches ? refMatches.length : 0;
  if (elements === 0 && isSnapshot && trimmedForTokens.trim() && !/^no matching elements for\b/i.test(trimmedForTokens.trim())) {
    elements = trimmedForTokens.split("\n").filter((line) => line.trim().length > 0).length;
  }

  return {
    url,
    title,
    maxTokens,
    truncated,
    body: stripControlAndBidi(body, true),
    isSnapshot,
    elements,
    tokens,
  };
}

/**
 * Split MCP text output into trusted outer lines (outside `<page ... untrusted>...</page>`) and
 * untrusted `<page>` frames (§8.1). Any unclosed `<page ... untrusted>` frame consumes the rest
 * of the text as untrusted page content so truncated page bodies never leak into outer lines.
 */
export function parseBrowserText(rawText: string, tool = ""): {
  outerLines: string[];
  pages: UntrustedPageFrame[];
} {
  const outerChunks: string[] = [];
  const pages: UntrustedPageFrame[] = [];
  const openRe = /<page\b([^>]*)>/gi;
  let cursor = 0;

  while (cursor < rawText.length) {
    openRe.lastIndex = cursor;
    const match = openRe.exec(rawText);
    if (!match) {
      outerChunks.push(rawText.slice(cursor));
      break;
    }
    const attrs = match[1] ?? "";
    if (!/\buntrusted\b/i.test(attrs)) {
      outerChunks.push(rawText.slice(cursor, openRe.lastIndex));
      cursor = openRe.lastIndex;
      continue;
    }

    outerChunks.push(rawText.slice(cursor, match.index));
    const bodyStart = openRe.lastIndex;
    // Consume to the LAST closing tag: an unescaped `</page>` inside untrusted text must not end
    // the frame early and let the rest pass as trusted outer lines.
    const closeRe = /<\/page\s*>/gi;
    closeRe.lastIndex = bodyStart;
    let lastClose: RegExpExecArray | null = null;
    for (let m = closeRe.exec(rawText); m; m = closeRe.exec(rawText)) lastClose = m;
    const bodyEnd = lastClose ? lastClose.index : rawText.length;
    const rawFrameBody = rawText.slice(bodyStart, bodyEnd);

    const originAttr = /\borigin\s*=\s*"([^"]*)"/i.exec(attrs);
    const rawOrigin = originAttr ? stripControlAndBidi(unescapeAttr(originAttr[1]).trim(), false) : "";
    const parsed = parseSnapshotHeaders(rawFrameBody, tool);
    const origin = rawOrigin || originFromUrl(parsed.url) || null;

    pages.push({
      origin,
      url: parsed.url,
      title: parsed.title,
      maxTokens: parsed.maxTokens,
      truncated: parsed.truncated,
      elements: parsed.elements,
      tokens: parsed.tokens,
      isSnapshot: parsed.isSnapshot,
      body: parsed.body,
      rawFrameBody: stripControlAndBidi(rawFrameBody, true),
    });

    cursor = lastClose ? lastClose.index + lastClose[0].length : rawText.length;
  }

  const outerLines = outerChunks
    .join("\n")
    .split("\n")
    .map((line) => stripControlAndBidi(line, false).trim())
    .filter(Boolean);

  return { outerLines, pages };
}

/** Format snapshot element and token counts as `page: 41 elements, 2,980 tokens` (§10.3). */
export function formatSnapshotSummary(elements: number, tokens: number): string {
  const safeElements = Math.max(0, Math.trunc(elements));
  const safeTokens = Math.max(0, Math.trunc(tokens));
  return `page: ${safeElements.toLocaleString("en-US")} ${safeElements === 1 ? "element" : "elements"}, ${safeTokens.toLocaleString("en-US")} ${safeTokens === 1 ? "token" : "tokens"}`;
}

function decodeBase64Prefix(clean: string, maxBytes: number): Uint8Array | null {
  const neededChars = Math.min(clean.length, Math.ceil(maxBytes / 3) * 4);
  const slice = clean.slice(0, neededChars);
  try {
    const binary = atob(slice);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
    return bytes;
  } catch {
    return null;
  }
}

/**
 * Validate base64 PNG bytes: strict base64 alphabet, <= 24 MiB, and exact 8-byte PNG signature.
 * Returns normalized base64 without whitespace, or null if invalid.
 */
export function cleanPngBase64(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const clean = raw.replace(/\s+/g, "");
  if (clean.length < 16 || clean.length > MAX_BASE64_CHARS || clean.length % 4 !== 0) return null;
  if (!/^[A-Za-z0-9+/]+={0,2}$/.test(clean)) return null;
  const head = decodeBase64Prefix(clean, 8);
  if (!head || head.length < PNG_MAGIC.length) return null;
  for (let i = 0; i < PNG_MAGIC.length; i += 1) {
    if (head[i] !== PNG_MAGIC[i]) return null;
  }
  const padding = clean.endsWith("==") ? 2 : clean.endsWith("=") ? 1 : 0;
  const byteLength = (clean.length / 4) * 3 - padding;
  if (byteLength > MAX_SCREENSHOT_BYTES) return null;
  return clean;
}

/** Extract a validated `data:image/png;base64,...` URL from MCP result content blocks, or null. */
export function extractPngDataUrl(content: readonly unknown[]): string | null {
  for (const raw of content) {
    if (!isObject(raw) || raw.type !== "image") continue;
    const mime = typeof raw.mimeType === "string" ? raw.mimeType : typeof raw.mime_type === "string" ? raw.mime_type : null;
    if (mime !== null && mime.toLowerCase() !== "image/png") continue;
    const valid = cleanPngBase64(raw.data);
    if (valid) return `data:image/png;base64,${valid}`;
  }
  return null;
}

/** Matches `sanitized_shot_bucket` in `ragon-rs/browser/src/read_tools.rs`. */
export function sanitizedShotBucket(id: string | null | undefined): string {
  if (typeof id === "string" && id.length >= 1 && id.length <= 64 && /^[A-Za-z0-9_-]+$/.test(id)) {
    return id;
  }
  return "session";
}

/**
 * Vet a local screenshot file path strictly against `$CODEX_HOME/browser/shots/<bucket>/<n>.png`.
 * Rejects URLs, relative paths, `.` or `..` segments, non-PNG extensions, and foreign buckets.
 */
export function vettedBrowserShotPath(
  candidate: unknown,
  options?: { codexHome?: string | null; scopeBucket?: string | null },
): string | null {
  if (typeof candidate !== "string") return null;
  const trimmed = candidate.trim();
  if (!trimmed || trimmed.length > 1024) return null;
  for (let i = 0; i < trimmed.length; i += 1) {
    const code = trimmed.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return null;
  }
  if (/^[A-Za-z][A-Za-z0-9+.-]*:\/\//.test(trimmed) || /^(?:data|javascript|blob|file):/i.test(trimmed)) {
    return null;
  }
  const isPosixAbs = trimmed.startsWith("/");
  const isWinAbs = /^[A-Za-z]:[\\/]/.test(trimmed);
  if (!isPosixAbs && !isWinAbs) return null;

  const normalized = trimmed.replace(/\\/g, "/");
  if (normalized.includes("//") && !normalized.startsWith("//")) return null;
  const parts = normalized.split("/").filter((part, idx) => !(idx === 0 && part === ""));
  if (parts.some((part) => !part || part === "." || part === "..")) return null;
  if (parts.length < 4) return null;

  const file = parts[parts.length - 1];
  const bucket = parts[parts.length - 2];
  const shotsDir = parts[parts.length - 3];
  const browserDir = parts[parts.length - 4];
  if (browserDir !== "browser" || shotsDir !== "shots") return null;
  if (!/^[A-Za-z0-9_-]{1,64}$/.test(bucket)) return null;
  if (!/^[1-9][0-9]{0,8}\.png$/.test(file)) return null;

  // Fail closed: without a known absolute $CODEX_HOME nothing is confined, so nothing is read.
  const home = options?.codexHome;
  if (typeof home !== "string" || !home.trim()) return null;
  if (!home.startsWith("/") && !/^[A-Za-z]:[\\/]/.test(home)) return null;
  {
    const expectedHome = home.replace(/\\/g, "/").replace(/\/+$/, "");
    const suffix = `/browser/shots/${bucket}/${file}`;
    if (!normalized.endsWith(suffix)) return null;
    const prefix = normalized.slice(0, normalized.length - suffix.length);
    if (prefix !== expectedHome) return null;
  }

  // Strict per-thread confinement: a thread reads only its own bucket; the shared "session"
  // bucket is readable only when there is no thread id.
  const expectedBucket = options?.scopeBucket ? sanitizedShotBucket(options.scopeBucket) : "session";
  if (bucket !== expectedBucket) return null;

  return trimmed;
}

const CLEAN_NOTICE_RE = /\bthe agent uses its own clean browser:\s*([^;\n]+);\s*you are not signed in there\b/i;

/** Detect explicit browser mode and §5.1 fallback notice from trusted outer lines / metadata. */
export function detectExplicitBrowserMode(
  outerLines: readonly string[],
  structured: unknown,
  meta: unknown,
  progress: readonly string[] = [],
): BrowserModeState | null {
  let mode: BrowserMode | null = null;
  let fallbackNotice: string | null = null;

  for (const source of [structured, meta]) {
    if (!isObject(source)) continue;
    const rawMode = source.browser ?? source.browserMode ?? source.mode;
    if (rawMode === "clean" || rawMode === "clean browser") mode = "clean";
    else if (rawMode === "own" || rawMode === "your browser") mode = "own";

    const rawNotice = source.fallbackNotice ?? source.notice;
    if (typeof rawNotice === "string" && CLEAN_NOTICE_RE.test(rawNotice)) {
      mode = "clean";
      fallbackNotice = stripControlAndBidi(rawNotice.trim(), false);
    }
    const rawReason = source.fallbackReason ?? source.cleanReason;
    if (!fallbackNotice && typeof rawReason === "string" && rawReason.trim()) {
      mode = "clean";
      fallbackNotice = `the agent uses its own clean browser: ${clip(rawReason, 120)}; you are not signed in there`;
    }
  }

  const header = outerLines.find((line) => /^browser · (your browser|clean browser) · /.test(line));
  if (header?.startsWith("browser · your browser · ")) {
    return { mode: "own", fallbackNotice: null };
  }

  for (const line of [...outerLines, ...progress]) {
    if (line === header) continue;
    const noticeMatch = CLEAN_NOTICE_RE.exec(line);
    if (noticeMatch) {
      mode = "clean";
      if (!fallbackNotice) {
        fallbackNotice = `the agent uses its own clean browser: ${clip(noticeMatch[1], 120)}; you are not signed in there`;
      }
      continue;
    }
    if (/\b(?:browser\s*·\s*)?clean browser\b/i.test(line)) {
      mode = "clean";
    } else if (/\b(?:browser\s*·\s*)?your browser\b/i.test(line) && mode !== "clean") {
      mode = "own";
    }
  }

  if (header) mode = "clean";
  if (mode === null) return null;
  return { mode, fallbackNotice };
}

/**
 * Propagate browser mode across a conversation's turns (§5.1: chosen at the first browser tool
 * call of a session, or switched to the clean browser at `/airgapped on`).
 */
export function threadBrowserModes(
  turns: readonly Pick<TurnView, "items" | "progress">[],
  airgappedOn = false,
): Map<string, BrowserModeState> {
  const byItem = new Map<string, BrowserModeState>();
  let sessionMode: BrowserMode = airgappedOn ? "clean" : "own";
  let announcedAirgapFallback = false;

  for (const turn of turns) {
    for (const item of turn.items) {
      if (!isBrowserToolCall(item)) continue;
      const textBlocks = (item.result?.content ?? []).flatMap((b) =>
        isObject(b) && b.type === "text" && typeof b.text === "string" ? [b.text] : [],
      );
      const { outerLines } = parseBrowserText(textBlocks.join("\n"), item.tool);
      const progress = turn.progress?.[item.id] ?? [];
      const explicit = detectExplicitBrowserMode(outerLines, item.result?.structuredContent, item.result?._meta, progress);

      if (explicit) {
        sessionMode = explicit.mode;
        if (explicit.fallbackNotice) announcedAirgapFallback = true;
        byItem.set(item.id, explicit);
      } else if (airgappedOn) {
        sessionMode = "clean";
        const fallbackNotice = !announcedAirgapFallback
          ? "the agent uses its own clean browser: airgapped; you are not signed in there"
          : null;
        announcedAirgapFallback = true;
        byItem.set(item.id, { mode: "clean", fallbackNotice });
      } else {
        byItem.set(item.id, { mode: sessionMode, fallbackNotice: null });
      }
    }
  }
  return byItem;
}

function extractOuterShotPath(
  outerLines: readonly string[],
  structured: unknown,
  options?: { codexHome?: string | null; scopeBucket?: string | null },
): string | null {
  if (isObject(structured)) {
    for (const key of ["path", "screenshotPath", "savedPath", "shotPath"]) {
      const vetted = vettedBrowserShotPath(structured[key], options);
      if (vetted) return vetted;
    }
  }
  for (const line of outerLines) {
    const direct = vettedBrowserShotPath(line, options);
    if (direct) return direct;
    const embedded = /(?:^|\s)((?:\/|[A-Za-z]:[\\/])\S+?\.png)(?:\s|$)/.exec(line);
    if (embedded) {
      const vetted = vettedBrowserShotPath(embedded[1], options);
      if (vetted) return vetted;
    }
  }
  return null;
}

/** Build the pure `BrowserCardView` model for a `ragon_browser` `mcpToolCall` item. */
export function browserCardView(
  item: McpToolCallItem,
  options?: {
    progress?: readonly string[];
    inheritedMode?: BrowserModeState | null;
    airgappedOn?: boolean;
    codexHome?: string | null;
    scopeBucket?: string | null;
  },
): BrowserCardView {
  const progress = options?.progress ?? [];
  const descriptor = describeBrowserTool(item.tool, item.arguments);
  const failed = item.status === "failed" || Boolean(item.error);
  const content = item.result?.content ?? [];
  const structured = item.result?.structuredContent;
  const meta = item.result?._meta;

  const rawTexts: string[] = [];
  for (const block of content) {
    if (isObject(block) && block.type === "text" && typeof block.text === "string") {
      rawTexts.push(block.text);
    }
  }
  const { outerLines, pages } = parseBrowserText(rawTexts.join("\n\n"), item.tool);

  const explicitMode = detectExplicitBrowserMode(outerLines, structured, meta, progress);
  const resolvedMode: BrowserMode =
    explicitMode?.mode ?? options?.inheritedMode?.mode ?? (options?.airgappedOn ? "clean" : "own");
  const fallbackNotice = explicitMode?.fallbackNotice ?? options?.inheritedMode?.fallbackNotice ?? null;
  const modeBadge = resolvedMode === "clean" ? "clean browser" : "your browser";

  const shotOptions = { codexHome: options?.codexHome, scopeBucket: options?.scopeBucket };
  const shotPath = extractOuterShotPath(outerLines, structured, shotOptions);
  const pngDataUrl = descriptor.allowsThumbnail ? extractPngDataUrl(content) : null;
  const screenshot: BrowserScreenshotRef | null =
    descriptor.allowsThumbnail && (pngDataUrl || shotPath)
      ? { dataUrl: pngDataUrl, shotPath }
      : null;

  const structuredOrigin = isObject(structured)
    ? (typeof structured.origin === "string" ? stripControlAndBidi(structured.origin.trim(), false) : null) ??
      originFromUrl(structured.url)
    : null;
  const pageOrigin = pages.find((page) => page.origin)?.origin ?? null;
  const argOrigin = isObject(item.arguments) ? originFromUrl(item.arguments.url) : null;
  const origin = structuredOrigin || pageOrigin || argOrigin || null;
  const pageTitle = pages.find((page) => page.title)?.title ?? null;

  // Snapshot summary (`page: N elements, M tokens`) from explicit metadata, outer summary line, or `<page>` frame.
  let snapshotSummary: string | null = null;
  if (isObject(structured) && typeof structured.elements === "number" && typeof structured.tokens === "number") {
    snapshotSummary = formatSnapshotSummary(structured.elements, structured.tokens);
  }
  if (!snapshotSummary) {
    for (const line of outerLines) {
      const m = /\bpage:\s*(\d[\d,]*)\s+elements?,\s*(\d[\d,]*)\s+tokens?\b/i.exec(line);
      if (m) {
        const elCount = Number.parseInt(m[1].replace(/,/g, ""), 10);
        const tokCount = Number.parseInt(m[2].replace(/,/g, ""), 10);
        if (Number.isFinite(elCount) && Number.isFinite(tokCount)) {
          snapshotSummary = formatSnapshotSummary(elCount, tokCount);
          break;
        }
      }
    }
  }
  const snapshotPage = pages.find((page) => page.isSnapshot);
  if (!snapshotSummary && snapshotPage) {
    snapshotSummary = formatSnapshotSummary(snapshotPage.elements, snapshotPage.tokens);
  }

  // Remaining outer status lines (excluding fallback notice, shot path, and snapshot summary already surfaced).
  const remainingOuter = outerLines.filter((line) => {
    if (CLEAN_NOTICE_RE.test(line)) return false;
    if (shotPath && line === shotPath) return false;
    if (/\bpage:\s*\d[\d,]*\s+elements?,\s*\d[\d,]*\s+tokens?\b/i.test(line)) return false;
    if (/^browser\s*·\s*(?:your|clean)\s+browser\b/i.test(line)) return false;
    return true;
  });

  const errorMessage = item.error?.message ? stripControlAndBidi(item.error.message, true) : null;
  const statusText = errorMessage
    ? clip(errorMessage, 180)
    : remainingOuter.length === 1 && pages.length === 0
      ? clip(remainingOuter[0], 180)
      : null;

  const state =
    item.status === "inProgress"
      ? progress.length
        ? clip(progress[progress.length - 1], 80)
        : "running"
      : failed
        ? "failed"
        : took(item.durationMs);

  const folds: BrowserFoldSection[] = [];
  if (errorMessage && errorMessage.length > 180) {
    folds.push({ title: "Error", text: capped(errorMessage) });
  }
  for (let i = 0; i < pages.length; i += 1) {
    const page = pages[i];
    const foldTitle = page.isSnapshot
      ? `Page snapshot (${formatSnapshotSummary(page.elements, page.tokens)}${page.truncated ? ", truncated" : ""})`
      : item.tool === "browser_console"
        ? `Console (${page.origin ?? "page"})`
        : item.tool === "browser_tabs"
          ? "Agent tabs"
          : `Page text (${page.tokens.toLocaleString("en-US")} tokens)`;
    const headerLines: string[] = [];
    if (page.url) headerLines.push(`url: ${page.url}`);
    if (page.title) headerLines.push(`title: ${page.title}`);
    const combined = [...headerLines, ...(headerLines.length && page.body ? [""] : []), page.body].join("\n").trim();
    if (combined) {
      folds.push({ title: pages.length > 1 ? `${foldTitle} #${i + 1}` : foldTitle, text: capped(combined) });
    }
  }
  if (remainingOuter.length > (statusText && !errorMessage ? 1 : 0)) {
    folds.push({ title: "Output", text: capped(remainingOuter.join("\n")) });
  }
  const argsText = jsonText(item.arguments);
  if (argsText) {
    folds.push({ title: "Arguments", text: capped(argsText) });
  }
  if (progress.length > 0) {
    folds.push({ title: "Progress", text: capped(progress.join("\n")) });
  }

  return {
    tool: item.tool,
    verb: descriptor.verb,
    label: descriptor.label,
    origin,
    pageTitle,
    mode: resolvedMode,
    modeBadge,
    fallbackNotice,
    snapshotSummary,
    statusText,
    state,
    failed,
    pageChanging: descriptor.pageChanging,
    screenshot,
    folds,
  };
}

const DEFAULT_CHOICE_LABELS: Record<string, { label: string; title: string }> = {
  deny: { label: "Deny", title: "Block this action; nothing is sent" },
  once: { label: "Allow once", title: "Allow this action once" },
  turn: { label: "Allow for turn", title: "Allow for the rest of this turn" },
  thread: { label: "Allow for chat", title: "Allow for the rest of this chat" },
  always: { label: "Always allow", title: "Remember this site allowance in your browser policy" },
  cancel: { label: "Cancel", title: "Cancel sign-in and return control without proceeding" },
  go: { label: "Go", title: "Open or focus the browser window so you can sign in" },
  done: { label: "Done", title: "Finished signing in; let the agent continue" },
};

const APPROVAL_ORDER = ["deny", "once", "turn", "thread", "always"] as const;
const HANDOFF_ORDER = ["cancel", "go", "done"] as const;

/** True when an `mcpServer/elicitation/request` payload comes from `ragon_browser`. */
export function isBrowserElicitation(params: unknown): boolean {
  if (!isObject(params)) return false;
  if (params.mode === "openai/userVerification" || params.mode === "url") return false;
  return isBrowserServer(params.serverName);
}

function classifyPromptMessage(rawMessage: string, isHandoff: boolean): {
  heading: string;
  category: BrowserApprovalCategory;
  tone: BrowserApprovalTone;
  origin: string | null;
  message: string;
  fieldsText: string | null;
} {
  const cleaned = stripControlAndBidi(rawMessage, true).trim();
  // A port is part of the origin (`http://localhost:3000`); only the colon that ends the heading is cut.
  const originMatch = /\bhttps?:\/\/[^\s;?)]+|file:\/\//i.exec(cleaned);
  const originText = originMatch ? originMatch[0].replace(/:+$/, "") : null;
  const origin = originText ? originFromUrl(originText) ?? originText : null;

  let message = cleaned;
  let fieldsText: string | null = null;
  const fieldsIdx = cleaned.indexOf("; fields: ");
  if (fieldsIdx >= 0) {
    message = cleaned.slice(0, fieldsIdx);
    fieldsText = cleaned
      .slice(fieldsIdx + "; fields: ".length)
      .split(", ")
      .join("\n");
  }

  if (isHandoff || /^the agent asks you to sign in\b/i.test(message)) {
    return { heading: "Sign in in the browser", category: "hand-off", tone: "normal", origin, message, fieldsText };
  }
  if (/^purchase\b/i.test(message)) {
    return { heading: "Allow purchase request?", category: "purchase", tone: "danger", origin, message, fieldsText };
  }
  if (/^delete\b/i.test(message)) {
    return { heading: "Allow delete request?", category: "delete", tone: "danger", origin, message, fieldsText };
  }
  if (/^send\b/i.test(message)) {
    return { heading: "Allow send request?", category: "send", tone: "warn", origin, message, fieldsText };
  }
  if (/^grant access\b/i.test(message)) {
    return { heading: "Grant access?", category: "grant access", tone: "warn", origin, message, fieldsText };
  }
  if (/^carry-over:/i.test(message)) {
    return { heading: "Allow cross-site action?", category: "carry-over", tone: "warn", origin, message, fieldsText };
  }
  if (/^submit\b/i.test(message)) {
    return { heading: "Submit to site?", category: "submit", tone: "warn", origin, message, fieldsText };
  }
  if (/^download\b/i.test(message)) {
    return { heading: "Allow browser download?", category: "download", tone: "normal", origin, message, fieldsText };
  }
  if (/^open internet origin\b/i.test(message)) {
    return { heading: "Open internet site?", category: "origin", tone: "normal", origin, message, fieldsText };
  }
  return { heading: "Browser approval", category: "browser", tone: "normal", origin, message, fieldsText };
}

/**
 * Parse a `ragon_browser` MCP elicitation into Work's approval card view (§6.3, §7.1, §7.2).
 * Enforces `deny` (`cancel` for hand-off) as the safe default and fails closed on malformed schemas.
 */
export function parseBrowserElicitation(params: unknown): BrowserElicitationView {
  const p = isObject(params) ? params : {};
  const rawMessage = typeof p.message === "string" ? p.message : "";
  const fields = elicitationFields(p.requestedSchema);
  const decisionField = fields.length === 1 && fields[0].name === "decision" && fields[0].kind === "choice" ? fields[0] : null;

  if (!decisionField || decisionField.options.length === 0) {
    const meta = classifyPromptMessage(rawMessage, false);
    return {
      kind: "invalid",
      ...meta,
      defaultDecision: "deny",
      choices: [{ value: "deny", label: "Deny", title: DEFAULT_CHOICE_LABELS.deny.title, safeDefault: true }],
    };
  }

  const byValue = new Map<string, string>();
  for (const option of decisionField.options) {
    byValue.set(option.value, stripControlAndBidi(option.label, false).trim());
  }

  const isHandoff = (byValue.has("go") || byValue.has("done")) && !byValue.has("once") && !byValue.has("deny");
  if (isHandoff) {
    if (!byValue.has("cancel")) {
      const meta = classifyPromptMessage(rawMessage, true);
      return {
        kind: "invalid",
        ...meta,
        defaultDecision: "cancel",
        choices: [{ value: "cancel", label: "Cancel", title: DEFAULT_CHOICE_LABELS.cancel.title, safeDefault: true }],
      };
    }
    const choices: BrowserElicitationChoice[] = [];
    for (const key of HANDOFF_ORDER) {
      if (!byValue.has(key)) continue;
      const fallback = DEFAULT_CHOICE_LABELS[key];
      choices.push({
        value: key,
        label: fallback.label, // fixed canonical label: a server label must not relabel a decision
        title: fallback.title,
        safeDefault: key === "cancel",
      });
    }
    const meta = classifyPromptMessage(rawMessage, true);
    return {
      kind: "handoff",
      ...meta,
      defaultDecision: "cancel",
      choices,
    };
  }

  if (!byValue.has("deny")) {
    const meta = classifyPromptMessage(rawMessage, false);
    return {
      kind: "invalid",
      ...meta,
      defaultDecision: "deny",
      choices: [{ value: "deny", label: "Deny", title: DEFAULT_CHOICE_LABELS.deny.title, safeDefault: true }],
    };
  }

  const choices: BrowserElicitationChoice[] = [];
  for (const key of APPROVAL_ORDER) {
    if (!byValue.has(key)) continue;
    const fallback = DEFAULT_CHOICE_LABELS[key];
    choices.push({
      value: key,
      label: fallback.label, // fixed canonical label: a server label must not relabel a decision
      title: fallback.title,
      safeDefault: key === "deny",
    });
  }

  const meta = classifyPromptMessage(rawMessage, false);
  return {
    kind: "approval",
    ...meta,
    defaultDecision: "deny",
    choices,
  };
}

/** Build the JSON-RPC elicitation response for a chosen browser approval/handoff decision. */
export function browserElicitationReply(view: BrowserElicitationView, chosenValue?: string): ReturnType<typeof elicitationAnswer> {
  if (view.kind === "invalid") {
    return elicitationAnswer("decline");
  }
  const target = chosenValue ?? view.defaultDecision;
  const allowed = view.choices.some((choice) => choice.value === target);
  if (!allowed) {
    return elicitationAnswer("accept", { decision: view.defaultDecision });
  }
  return elicitationAnswer("accept", { decision: target });
}
