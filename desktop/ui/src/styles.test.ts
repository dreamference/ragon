// The look's rules that a stylesheet can break without any test of behaviour noticing
// (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §3, §5 "Look"): every token of §3.6 is on :root,
// the dark theme (item 11, approved) redefines every colour but the accent and is written
// the same way twice (for html[data-theme="dark"] and for the system's dark theme before any script
// has run), and nothing is fetched from outside the bundle (the app is air-gapped; the CSP allows
// only `'self'` fonts). Contrast is contrast.test.ts's.

import { readdirSync, readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import admin from "./admin/admin.css?inline";
import logo from "../../../ragon-rs/web/static/ragon-app-icon.png?inline";
import design from "../../../ragon-rs/web/static/design.css?raw";
import fonts from "./fonts.css?raw";
import entry from "./main.tsx?raw";
import workspace from "./styles.css?raw";
import interLicence from "./fonts/OFL-Inter.txt?raw";
import monoLicence from "./fonts/OFL-JetBrainsMono.txt?raw";
import readableLicence from "./fonts/OFL-AtkinsonHyperlegible.txt?raw";
import { READABLE_FONT, cleanAppearance } from "./prefs";
import iconsLicence from "./icons.LICENSE.txt?raw";

it("loads all workspace stylesheet parts in numeric order without changing their bytes", () => {
  const directory = new URL("./styles/", import.meta.url);
  const parts = readdirSync(directory).filter(name => name.endsWith(".css")).sort();
  expect(parts.map(name => name.slice(0, 3))).toEqual(
    Array.from({ length: 22 }, (_, index) => `p${String(index + 1).padStart(2, "0")}`),
  );
  const joined = Buffer.concat(parts.map(name => readFileSync(new URL(name, directory))));
  expect(Buffer.from(workspace).equals(joined)).toBe(true);
});

const css = design + fonts + workspace;
const bundledFonts = Object.keys(import.meta.glob("./fonts/*.woff2"));

/** The declarations of the first rule whose selector is exactly `selector`. */
function block(selector: string): Map<string, string> {
  const start = css.indexOf(`\n${selector} {`);
  expect(start, `${selector} in styles.css`).toBeGreaterThanOrEqual(0);
  const body = css.slice(css.indexOf("{", start) + 1, css.indexOf("\n}", start));
  const declarations = new Map<string, string>();
  for (const match of body.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) declarations.set(match[1], match[2].trim());
  return declarations;
}

const SPEC_TOKENS = [
  "--font-ui", "--font-code", "--size-base",
  "--canvas", "--panel", "--text", "--muted", "--line", "--accent", "--accent-soft", "--danger", "--add", "--del",
  "--accent-text", "--on-accent", "--on-danger",
  "--radius-sm", "--radius-md", "--radius-lg",
  "--motion-fast", "--motion-slow",
];

/** The stylesheet without its comments, which may name a selector no rule uses. */
// A Windows checkout may have CRLF line endings; the rules below are matched with \n.
const rules = css.replace(/\r\n/g, "\n").replace(/\/\*[\s\S]*?\*\//g, "");

describe("the look", () => {
  it("embeds the shared Admin logo for the development renderer", () => {
    expect(logo).toMatch(/^data:image\/png;base64,/);
    expect(admin).toContain(logo);
  });

  it("loads the same design sheet as the public Admin pages", () => {
    expect(entry).toContain('import "../../../ragon-rs/web/static/design.css";');
    expect(workspace).not.toMatch(/^\s*--canvas:/m);
  });

  it("keeps every token of §3.6 on :root, with the specified radii and durations", () => {
    const root = block(":root");
    for (const token of SPEC_TOKENS) expect(root.has(token), token).toBe(true);
    expect(root.get("--radius-sm")).toBe("10px");
    expect(root.get("--radius-md")).toBe("12px");
    expect(root.get("--radius-lg")).toBe("20px");
    expect(root.get("--motion-fast")).toBe("150ms");
    expect(root.get("--motion-slow")).toBe("300ms");
    expect(root.get("--accent")).toBe("#0abab5");
  });

  it("draws a closed list, a field's focus, the settings cards and links the quiet way (tracker #964)", () => {
    const light = block(":root");
    const dark = block(':root[data-theme="dark"]');
    expect([light.get("--scrim"), dark.get("--scrim")]).toEqual(["rgba(0, 0, 0, 0.14)", "rgba(0, 0, 0, 0.25)"]);
    expect(rules).toMatch(/\ninput:focus-visible, textarea:focus-visible, select:focus-visible \{(?![^}]*box-shadow)[^}]*border-color: var\(--muted\); \}/);
    expect(rules).toMatch(/\nselect:where\(:not\(\[multiple\]\)\) \{ appearance: none;[^}]*min-height: 28px;[^}]*border-radius: 12\.5px;[^}]*background-image: linear-gradient\(/);
    // A shorthand background on one list would take its chevron away, a shorthand padding would run the text under it.
    for (const [rule] of rules.matchAll(/[^{}]*\bselect\b[^{}]*\{[^}]*\}/g)) {
      if (/^\s*input, textarea, select/.test(rule) || /user-select/.test(rule.split("{")[1]) || !/\bselect\b/.test(rule.split("{")[0])) continue;
      expect(rule).not.toMatch(/[ {]background:|[ {]padding:/);
    }
    expect(rules).toMatch(/\.setting-rows \{ border-color: color-mix\(in srgb, var\(--text\) 8%, transparent\); border-radius: 20px; background: var\(--raised\); \}/);
    expect(rules).toMatch(/\.setting-title \{ font-size: 13px; font-weight: 500;/);
    expect(rules).toMatch(/\.setting-control input\[type="number"\] \{ width: 96px; height: 28px; \}/);
    expect(rules).toMatch(/\.switch \{[^}]*padding: 0; border: none;/);
    expect(rules).toMatch(/\.markdown a, \.setting-note a \{ color: var\(--link\);/);
  });

  it("names the bundled faces in the font stacks", () => {
    const root = block(":root");
    expect(root.get("--font-ui")).toContain("Inter");
    expect(root.get("--font-code")).toContain('"JetBrains Mono"');
  });

  it("has a light theme on :root and a dark one redefining every colour token but the accent", () => {
    expect(rules).toMatch(/:root \{[^}]*color-scheme: light;/);
    const root = block(":root");
    const dark = block(':root[data-theme="dark"]');
    const colours = [...root].filter(([, value]) => /#[0-9a-f]{3,6}\b|rgba?\(/i.test(value)).map(([token]) => token);
    expect(colours.length).toBeGreaterThan(30);
    for (const token of colours.filter((token) => token !== "--accent")) expect(dark.has(token), token).toBe(true);
    expect(dark.has("--accent")).toBe(false);
    for (const token of dark.keys()) expect(colours, token).toContain(token);
    expect(rules).toMatch(/:root\[data-theme="dark"\] \{[^}]*color-scheme: dark;/);
  });

  it("follows the system's dark theme with the same body, unless the page says light", () => {
    const body = (from: number) => rules.slice(rules.indexOf("{", from) + 1, rules.indexOf("\n}", from));
    const explicit = rules.indexOf('\n:root[data-theme="dark"] {');
    const media = rules.indexOf("@media (prefers-color-scheme: dark) {\n:root:not([data-theme=\"light\"]) {");
    expect(explicit).toBeGreaterThanOrEqual(0);
    expect(media).toBeGreaterThanOrEqual(0);
    const inner = rules.indexOf(":root:not(", media);
    expect(body(inner)).toBe(body(explicit));
    expect(rules.match(/prefers-color-scheme/g)?.length).toBe(1);
  });

  it("draws the composer's foot 28px tall, its pickers with one padding and no filled row, and the subagents as wide as the box (tracker #971)", () => {
    expect(rules).toMatch(/\.composer-actions :is\(\.chip, button\.icon, button\.steer\) \{ height: 28px; \}/);
    expect(rules).toMatch(/button\.round \{[^}]*width: 28px; height: 28px;/);
    expect(rules).toMatch(/\.composer textarea \{[^}]*min-height: 56px;/);
    expect(rules).toMatch(/\.picker \{[^}]*padding: 4px;[^}]*border-radius: 20px/);
    expect(rules).toMatch(/\.menu \{[^}]*padding: 4px;[^}]*border-radius: 20px/);
    expect(rules).not.toMatch(/\.picker > button\[aria-checked/);
    expect(rules).toMatch(/\.permission-menu > button\[role="menuitemradio"\] \{ min-height: 43px; \}/);
    expect(rules).toMatch(/\.subagents \{ max-width: var\(--column\); width: calc\(100% - 32px\);[^}]* margin: 0 auto 6px; font-size: 13px; \}/);
    expect(rules).toMatch(/button\.icon\.bar-action \{[^}]*min-width: 28px; height: 28px; border-radius: 12px;/);
  });

  it("shares one set of type sizes, a pressed state, quiet scroll bars and the system's own face (tracker #961)", () => {
    const sizes = new Set([...rules.matchAll(/font-size: ([\d.]+)px/g)].map((match) => Number(match[1])));
    expect([...sizes].sort((a, b) => a - b).filter((size) => size !== 44)).toEqual([10, 12, 13, 14, 16, 18, 24, 28]);
    expect(rules).toMatch(/button:active:not\(:disabled\), summary:active \{ box-shadow: inset 0 0 0 100vmax var\(--hover\); \}/);
    expect(rules).toMatch(/\* \{[^}]*scrollbar-color: transparent transparent; \}/);
    expect(rules).toMatch(/:is\(:hover, :focus-within\) \{ scrollbar-color: var\(--scrollbar\) transparent; \}/);
    expect(rules).toMatch(/@media \(hover: none\), \(prefers-contrast: more\) \{ \* \{ scrollbar-color: var\(--scrollbar\) transparent; \} \}/);
    expect(rules).toMatch(/--font-ui: [^;]*"Segoe UI", system-ui, Inter,/);
    expect(rules).toMatch(/button\.icon \{[^}]*border-radius: 9\.375px;/);
  });

  it("stands the chats and the pane as two cards on the light frame, and lifts the box by its shadow alone (tracker #961)", () => {
    expect(rules).toMatch(/--chrome: #f6f6f6;/);
    expect(rules).toMatch(/--text: #1a1c1f;/);
    expect(rules).toMatch(/\.sidebar-body \{[^}]*background: light-dark\(#fcfcfc, var\(--panel\)\);/);
    expect(rules).toMatch(/\.title-row \+ \.work \.sidebar-body \{ margin-right: 4px; border: 1px solid light-dark\(var\(--line\), #1d1d1d\); border-radius: 10px; \}/);
    expect(rules).toMatch(/\.composer-card \{[^}]*box-shadow: 0 0 0 1px [^;]*, 0 4px 80px 8px rgb\(0 0 0 \/ 2\.4%\); \}/);
    expect(rules).not.toMatch(/\.efforts/);
    expect(rules).toMatch(/\.permission-menu \{ width: 390px; \}/);
    expect(rules).toMatch(/\.menu-search input\[type="search"\]:focus-visible \{[^}]*border: none;[^}]*box-shadow: none;/);
    expect(rules).toMatch(/\.avatar-button \.avatar \{[^}]*width: 26px; height: 26px;/);
    // The hero's own New task and Run now are for a window whose sidebar is away.
    expect(rules).toMatch(/\n\.page-hero-actions \{ display: none; gap: 8px; justify-content: center; \}/);
    expect(rules).toMatch(/\.work\.sidebar-hidden \.page-hero-actions \{ display: flex; \}/);
    expect(rules.match(/\.page-hero-actions \{/g)).toHaveLength(3);
    expect(rules).toMatch(/@media \(max-width: 760px\) \{ \.page-hero-actions \{ display: flex; \} \}/);
  });

  it("sets a Settings card's label dark over it, its text in a 510px column and its lines in from the edges (tracker #965)", () => {
    expect(rules).toMatch(/\.setting-card-title \{ margin: 0 0 12px;[^}]*font-size: 14px; font-weight: 500; line-height: 21px; color: var\(--text\); \}/);
    expect(rules).toMatch(/\.setting-card:has\(> \.setting-card-title, > \.card-head\) \{ margin-top: 36px; \}/);
    expect(rules).toMatch(/\.setting-text \{[^}]*max-width: 510px;/);
    expect(rules).toMatch(/\.setting-row \+ \.setting-row,[^{]*\{ background: linear-gradient\(var\(--line\), var\(--line\)\) center top \/ calc\(100% - 32px\) 1px no-repeat; \}/);
    expect(rules).toMatch(/\.settings-page h3:first-child \+ p \{ margin: -36px 0 40px; font-size: 14px; line-height: 24px; color: var\(--muted\); \}/);
    expect(rules).toMatch(/\.switch \{[^}]*width: 32px; height: 20px;[^}]*transition: background var\(--motion-fast\) cubic-bezier\(0, 0, 0\.2, 1\); \}/);
    expect(rules).toMatch(/\.switch:checked::after \{ inset-inline-start: 14px; \}/);
  });

  it("marks the chosen chat and the chosen command with one light grey, and an empty list in quiet 14px (tracker #965)", () => {
    for (const row of ["\\.thread-row\\.selected", "\\.command-menu li\\.selected, [^{]*"]) expect(rules).toMatch(new RegExp(`\\n${row} ?\\{ background: light-dark\\(color-mix\\(in srgb, var\\(--text\\) 5\\.5%, transparent\\), var\\(--selected\\)\\); \\}`));
    expect(rules).toMatch(/\n\.empty\.small \{ color: var\(--faint\); font-size: 14px; margin: 0; padding: 8px; \}/);
  });

  it("tints lines, hover and selection with the ink, veils lightly, and keeps corners to one set (tracker #963)", () => {
    const [light, dark] = [block(":root"), block(':root[data-theme="dark"]')];
    expect(["--line", "--line-strong", "--hover", "--selected", "--scrim"].map((token) => light.get(token)))
      .toEqual(["#ebebeb", "#e0e0e1", "rgba(26, 28, 31, 0.055)", "rgba(26, 28, 31, 0.1)", "rgba(0, 0, 0, 0.14)"]);
    expect(dark.get("--scrim")).toBe("rgba(0, 0, 0, 0.25)");
    expect(rules).toMatch(/\.composer-card \{[^}]*background: light-dark\(var\(--raised\), #363636\);[^}]*0 0 0 1px light-dark\([^;]*, #3e3e3e\)/);
    expect(rules).toMatch(/@media \(max-width: 900px\) \{ :root \{ --sidebar: 283px; \} \}/);
    const heights = new Set([...rules.matchAll(/line-height: (1\.\d+)/g)].map((match) => match[1]));
    expect([...heights].sort()).toEqual(["1.3", "1.38", "1.43", "1.5", "1.54"]);
  });

  it("rings the focused control in blue inside its edge, and an accent button outside it (tracker #963)", () => {
    for (const root of [":root", ':root[data-theme="dark"]']) expect(block(root).get("--focus-ring")).toBe("#3a83f7");
    expect(rules).toMatch(/button:focus-visible, a:focus-visible, summary:focus-visible \{ outline: 2px solid var\(--focus-ring\); outline-offset: -2px; \}/);
    expect(rules).toMatch(/button\.primary:focus-visible \{ outline-offset: 2px; \}/);
    expect(rules).toMatch(/::selection \{ background: color-mix\(in srgb, var\(--focus-ring\) 28%, transparent\); \}/);
  });

  it("gives the icon buttons a clear edge and no padding of their own, and buttons a plain 150 ms ease (tracker #963)", () => {
    expect(rules).toMatch(/button\.icon \{[^}]*border: 1px solid transparent;[^}]*line-height: 1;/);
    for (const row of ["\\.title-row button\\.icon", "\\.composer-actions button\\.icon", "\\.sidebar-toggle, \\.nav-button"]) expect(rules).toMatch(new RegExp(`\\n${row} \\{[^}]*width: 28px;[^}]*padding: 0;`));
    expect(rules).toMatch(/\nbutton \{[^}]*transition: background-color var\(--motion-fast\) ease,/);
  });

  it("brings menus and dialogs in with a fade, only where motion is wanted (tracker #963)", () => {
    expect(rules).toMatch(/@keyframes surface-in \{ from \{ opacity: 0; translate: 0 4px; \} \}/);
    expect(rules).toMatch(/@media \(prefers-reduced-motion: no-preference\) \{ :is\(\.menu, \.picker, \.completions, \.dialog, \.admin-dialog\) \{ animation: surface-in var\(--motion-fast\) ease; \} \}/);
  });

  it("centres a Settings page's 727px column, with white cards and filled keys (tracker #963)", () => {
    expect(rules).toMatch(/\.settings-view \.settings-page \{(?![^}]*max-width)[^}]*calc\(126px - var\(--title-row, 0px\)\)\) max\(32px, calc\(\(100% - 727px\) \/ 2\)\) 48px;/);
    expect(rules).toMatch(/\.settings-page h3:first-child \{[^}]*font-weight: 500; line-height: 33\.6px; \}/);
    expect(rules).toMatch(/\.key-chip kbd \{ border-radius: 10px; box-shadow: none; \}/);
  });

  it("fuses the start row to the box as one tray, and draws the home titles large and regular (tracker #972)", () => {
    expect(rules).toMatch(/\.start-row \{[^}]*min-height: 38px; max-width: calc\(var\(--column\) - 28px\); width: calc\(100% - 60px\);[^}]*border-radius: var\(--radius-lg\) var\(--radius-lg\) 0 0;/);
    expect(rules).toMatch(/\.start-row:has\(\+ \.composer\) \{ padding-bottom: 21px; margin-bottom: -16px; \}/);
    expect(rules).toMatch(/\.start-row \.chip \{[^}]*height: 28px; padding: 0 8px; background: none; color: var\(--faint\); font-size: 13px;/);
    expect(rules).toMatch(/\.permission-chip \{[^}]*background: none; font-size: 13px;/);
    expect(rules).toMatch(/\.ask-empty h1 \{[^}]*font-size: 28px; font-weight: 400; line-height: 33\.6px; letter-spacing: normal;/);
    expect(rules).not.toMatch(/\.bar \.title \{[^}]*max-width: 40%/);
  });

  it("gives everything under the desktop app's title row the height that is left (tracker #972)", () => {
    expect(rules).toMatch(/html\[data-host="electron"\]:has\(\.title-row\) \{ --title-row: 36px; \}/);
    for (const part of [/\.work \{[^}]*/, /\.work > \.page \{[^}]*/, /\.thread-pane \{ height[^}]*/]) expect(rules.match(part)?.[0], String(part)).toContain("calc(100dvh - var(--title-row, 0px))");
    // The views over the whole window start under the row (tracker #1148), in a narrow window too.
    for (const view of ["output-view", "welcome-page"]) {
      const covers = [...rules.matchAll(new RegExp(`\\.${view}(?:\\[open\\])? \\{[^}]*position: fixed;[^}]*`, "g"))].map((match) => match[0]);
      expect(covers.length, view).toBeGreaterThan(0);
      for (const rule of covers) {
        expect(rule).toContain("inset: var(--title-row, 0px) 0 0;");
        expect(rule).not.toMatch(/height: 100dvh/);
      }
    }
    expect(rules).toMatch(/html\[data-host="electron"\] \.output-view-bar \{ padding-right: max\(14px, calc\(var\(--window-controls\) \+ 12px\)\); \}/);
  });

  it("draws the rail, the menus, the palette and the dialogs by the second list of measures (tracker #960)", () => {
    expect(rules).toMatch(/\.rail \{[^}]*gap: 8px; width: 52px;[^}]*background: var\(--chrome\); \}/);
    expect(rules).not.toMatch(/\.rail \{[^}]*border-right/);
    expect(rules).toMatch(/\.rail-button \{[^}]*width: 36px; height: 36px;[^}]*color: var\(--faint\);/);
    expect(rules).toMatch(/\.mode-button \{[^}]*min-width: 84px; height: 32px; padding: 0 6px;[^}]*font-weight: 600; font-size: 18px;/);
    expect(rules).toMatch(/\.menu \.menu-anchor > button \{ border: none; background: none;[^}]*padding: 5px 8px;/);
    expect(rules).toMatch(/\.model-menu \{ width: 255px; \}/);
    expect(rules).not.toMatch(/\.palette-backdrop \{[^}]*background/);
    expect(rules).toMatch(/\.palette \.palette-group \{[^}]*font-size: 13px; font-weight: 400; color: var\(--faint\);/);
    expect(rules).not.toMatch(/\.palette-field \{[^}]*border-bottom/);
    expect(rules).toMatch(/\.project-instructions \{[^}]*border-radius: var\(--radius-sm\); background: none;[^}]*resize: none;/);
    expect(rules).toMatch(/\.dialog > header \{[^}]*margin-bottom: 16px;/);
    expect(rules).toMatch(/\.setting-rows \{[^}]*border-radius: 20px;/);
    expect(rules).toMatch(/\.link-button \{ border: none; background: none; color: var\(--muted\);/);
    expect(rules).toMatch(/\.subagents \.link-button\.danger \{ color: var\(--muted\); \}/);
    expect(rules).toMatch(/\.page-tools input\[type="search"\] \{ width: 240px; height: 32px;/);
  });

  it("frames the window's body and draws the rail and the chats' rows at their sizes (tracker #973)", () => {
    expect(css).toMatch(/\n\s+--sidebar: 333px;/);
    expect(rules).toMatch(/\.work\.sidebar-hidden \{ grid-template-columns: var\(--rail\) 1fr; \}/);
    expect(rules).toMatch(/\.title-row \+ \.work \{ box-sizing: border-box; padding: 0 4px 4px 0; background: var\(--chrome\); \}/);
    expect(rules).toMatch(/\.sidebar \{(?![^}]*transition)[^}]*\}/);
    expect(rules).toMatch(/\.sidebar-body \{[^}]*gap: 1px;/);
    expect(rules).toMatch(/\.nav-row \{[^}]*min-height: 30px; padding: 0 8px;/);
    expect(rules).toMatch(/\.section-label, \.project h2 \{[^}]*font-size: 14px; font-weight: 500; line-height: 21px;/);
    expect(rules).toMatch(/\.thread \{[^}]*padding-block: 5px; padding-inline: 8px 5px;[^}]*font-size: 14px; line-height: 20px;/);
    expect(rules).toMatch(/\.thread-label \{ mask-image: linear-gradient\(/);
    expect(rules).toMatch(/\.row-actions \.icon \{ width: 20px; height: 20px;[^}]*border-radius: 50%;/);
    expect(rules).not.toMatch(/\.thread-row:hover \{/);
    expect(rules).not.toMatch(/\.age \{/);
    expect(rules).toMatch(/\.tip \{[^}]*padding: 5px 12px; border-radius: var\(--radius-pill\); border: 1px solid rgb\(255 255 255 \/ 5%\); background: var\(--text\);[^}]*color: var\(--canvas\); font-size: 13px;/);
    expect(rules).toMatch(/@keyframes shimmer/);
    expect(rules).toMatch(/\[dir="rtl"\] \.rail-button \.tip \{ left: auto; right: calc\(100% \+ 8px\); \}/);
  });

  it("draws the Scheduled, Customize and Activity pages at their sizes (tracker #974)", () => {
    expect(rules).toMatch(/\.page-title > div:first-child \{ flex: 1 1 160px; min-width: 0; \}/);
    expect(rules).toMatch(/\.page-title h2 \{ margin: 0; font-size: 24px; font-weight: 500; line-height: 28\.8px; \}/);
    expect(rules).toMatch(/\.page-hero \{[^}]*margin: clamp\(0px, 14vh, 162px\) auto 24px;/);
    expect(rules).toMatch(/\n\.card \{(?![^}]*border:)[^}]*min-height: 60px;[^}]*border-radius: 20px; \}/);
    expect(rules).toMatch(/\.card-badge \{[^}]*width: 35px; height: 35px; border-radius: 10px;/);
    expect(rules).toMatch(/\.extensions-page h3 \{[^}]*font-size: 16px; font-weight: 400;/);
    expect(rules).toMatch(/\.scheduled-page \.night-archive h3 \{ font-size: 16px;/);
    expect(rules).toMatch(/\.markdown code\.file-chip \{[^}]*background: none; padding: 0; font: 500 14px var\(--font-ui\);/);
    // After ".rail .menu", which is as specific, so that it wins; logical sides, so right to left stays inside the window.
    expect(rules).toMatch(/\.rail \.menu \{[\s\S]*\.rail \.avatar-menu \{ bottom: calc\(100% \+ 8px\); inset-inline: 41px auto; \}/);
    expect(rules).toMatch(/\.mode-switch \.menu \{ top: calc\(100% \+ 8px\);/);
    expect(rules).toMatch(/\.bell-button\[aria-pressed="true"\] \{ color: var\(--focus-ring\);/);
  });

  it("keeps a way out of Scheduled where no rail is shown (tracker #974)", () => {
    expect(rules).toMatch(/\n\.scheduled-page > \.page-close \{ display: none; \}/);
    expect(rules).toMatch(/\.work\.popout \.scheduled-page > \.page-close \{ display: inline-flex; \}/);
    expect(rules).toMatch(/@media \(max-width: 760px\) \{ \.scheduled-page > \.page-close \{ display: inline-flex; \} \}/);
  });

  it("keeps the model chip within 240px and cuts the model's name, never its effort (tracker #976)", () => {
    expect(rules).toMatch(/\.model-chip \{ min-width: 0; max-width: min\(100%, 240px\); \}/);
    // The browser's blue clear mark of a search field is drawn in the text's grey.
    expect(rules).toMatch(/input\[type="search"\]::-webkit-search-cancel-button \{ appearance: none;[^}]*background: var\(--muted\);/);
    expect(rules).toMatch(/\.model-chip \.model-name \{ min-width: 0; overflow: hidden; text-overflow: ellipsis; \}/);
    expect(rules).toMatch(/\.import-history \{ list-style: none;/);
  });

  it("draws every icon at one of the set's sizes and at one weight, but the ticks of a checklist, the microphone and the pictures (tracker #976)", () => {
    const pages = import.meta.glob(["./*.tsx", "!./*.test.tsx"], { query: "?raw", import: "default", eager: true }) as Record<string, string>;
    const icons = Object.values(pages).flatMap((text) => text.match(/<Icon [^>]*?\/>/g) ?? []);
    expect(icons.length).toBeGreaterThan(100);
    const drawn = icons.filter((icon) => !/size=\{(36|40)\}/.test(icon));
    const values = (name: string) => [...new Set(drawn.flatMap((icon) => [...icon.matchAll(new RegExp(`${name}=\\{([\\d.]+)\\}`, "g"))].map((match) => Number(match[1]))))].sort((a, b) => a - b);
    expect(values("size")).toEqual([12, 14, 16, 18, 20]);
    expect(values("strokeWidth")).toEqual([2.25, 3]);
  });

  it("loads nothing from outside the bundle, and every font it names is a bundled file", () => {
    expect(css).not.toMatch(/@import/);
    expect(css).not.toMatch(/https?:\/\//);
    const urls = [...css.matchAll(/url\(\s*["']?([^"')]+)["']?\s*\)/g)].map((match) => match[1]);
    expect(urls.length).toBeGreaterThan(0);
    for (const url of urls) {
      expect(url).toMatch(/^\.\/fonts\/[\w.-]+\.woff2$/);
      expect(bundledFonts, url).toContain(url);
    }
  });

  it("ships the fonts' licences beside them, and the icons' beside the icons", () => {
    expect(interLicence).toContain("SIL Open Font License");
    expect(monoLicence).toContain("SIL Open Font License");
    expect(readableLicence).toContain("SIL Open Font License");
    expect(iconsLicence).toContain("ISC License");
  });

  it("paints the page's own background over the window's", () => {
    expect(css).toContain("body { background: var(--canvas); }");
    expect(block(":root").get("--canvas")).toBe("#ffffff");
  });
  it("offers a bundled readable font, a font list Appearance accepts (DESKTOP §16 B23)", () => {
    expect(css).toMatch(/font-family: "Atkinson Hyperlegible";[^}]*font-weight: 400;/);
    expect(css).toMatch(/font-family: "Atkinson Hyperlegible";[^}]*font-weight: 700;/);
    expect(cleanAppearance({ fontUi: READABLE_FONT }).fontUi).toBe(READABLE_FONT);
  });
  it("lays the Settings navigation out as a column and keeps the chat pane out of a second row (#80)", () => {
    expect(rules).toMatch(/\.settings-view \.settings-sidebar \{[^}]*flex-direction: column;/);
    expect(rules).toMatch(/\.work:has\(> \.page\) > \.thread-pane \{ display: contents; \}/);
    expect(rules).toMatch(/\.work:has\(> \.page\) > \.thread-pane > :not\(\.bar\):not\(\.toasts\) \{ display: none; \}/);
    expect(rules).toMatch(/\.thread-pane > \.bar \{[^}]*grid-row: 1;/);
  });
  it("draws a switch as a light track that turns blue, and one ring round the chosen theme and pet (tracker #967)", () => {
    expect(rules).toMatch(/input\[type="checkbox"\]\.switch \{[^}]*background: color-mix\(in srgb, var\(--text\) 10%, transparent\);/);
    expect(rules).toMatch(/input\[type="checkbox"\]\.switch:checked \{ background: #3a83f7; \}/);
    expect(rules).toMatch(/\.segmented \.mode-thumbnail\.selected \.theme-tile \{ box-shadow: 0 0 0 2px #3a83f7; \}/);
    expect(rules).toMatch(/\.segmented \.mode-thumbnail\.selected \{ background: none; box-shadow: none; \}/);
    expect(rules).toMatch(/\.theme-tile \{[^}]*width: 80px; height: 60px;/);
    expect(rules).toMatch(/\.pet-look:has\(input:checked\) \{[^}]*box-shadow: 0 0 0 2px #3a83f7;/);
  });
  it("starts Settings beside the rail, whose menus open over it (tracker #967, #968)", () => {
    expect(rules).toMatch(/\.settings-view \{ position: fixed; inset: 0; inset-inline-start: var\(--rail, 0px\);/);
    expect(rules).toMatch(/\.work\.popout, html\[data-host="ide"\] \.work \{ --rail: 0px; \}/);
    expect(rules).toMatch(/@media \(max-width: 760px\) \{ \.work \{ --rail: 0px; \} \}/);
    expect(rules).toMatch(/\.work:has\(> \.settings-view\) > \.sidebar \{[^}]*z-index: 26; overflow: visible;/);
    expect(rules).not.toContain("--rail-width");
  });
  it("sizes the Settings heading, search pill and one-line rows, and scrolls the list in a low window (tracker #967)", () => {
    expect(rules).toMatch(/\.settings-page h3:first-child \{[^}]*font-size: 28px;/);
    expect(rules).toMatch(/\.settings-sidebar h2 \{[^}]*font-size: 18px;/);
    expect(rules).toMatch(/\.settings-search input \{[^}]*height: 36px;[^}]*border-radius: 18px;/);
    expect(rules).toMatch(/\.settings-view \.settings-nav \{[^}]*overflow-y: auto;/);
    expect(rules).toMatch(/\.settings-view \.settings-nav button \{[^}]*height: 30px;[^}]*white-space: nowrap;/);
    expect(rules).toMatch(/\.setting-card \{ margin: 0 0 16px;/);
    expect(rules).toMatch(/\.profile-avatar \{[^}]*width: 112px; height: 112px;/);
  });
  it("shows a sidebar header's tools on hover, focus or while on, and always on a touch screen (tracker #967)", () => {
    expect(rules).toMatch(/\.section-head \.icon \{[^}]*width: 24px; height: 24px;[^}]*opacity: 0; \}/);
    expect(rules).toContain('.section-head:is(:hover, :focus-within) .icon, .section-head .icon[aria-pressed="true"] { opacity: 1; }');
    expect(rules).toMatch(/@media \(hover: none\) \{ \.section-head \.icon \{ opacity: 1; \} \}/);
  });
  it("sizes the answers' files dialog only: the header's Files button shares its class", () => {
    expect(rules).toMatch(/\.dialog\.ask-files \{[^}]*width: min\(640px/);
    expect(rules).not.toMatch(/(^|[}\n,])\s*\.ask-files\s*[{,]/);
  });
  it("draws shortcut chips, menu rows, page tabs and the thread's rows at their sizes (tracker #977)", () => {
    expect(rules).toMatch(/\nkbd \{[^}]*height: 20px;[^}]*font-family: var\(--font-ui\);[^}]*border-radius: 10px;[^}]*box-shadow: inset 0 0 0 1px/);
    expect(rules).not.toMatch(/\nkbd \{[^}]*border-bottom-width/);
    expect(rules).toMatch(/\.sidebar-toggle, \.nav-button \{ width: 28px; height: 28px;/);
    for (const row of ["\\.menu > button", "\\.menu-row > button:first-child"]) expect(rules).toMatch(new RegExp(`\\n${row} \\{[^}]*min-height: 28px; padding: 5px 8px; line-height: 18px;`));
    expect(rules).toMatch(/\.page \.review-scopes button \{ min-height: 36px; padding: 0 16px;/);
    expect(rules).toMatch(/\.item\.user \{[^}]*max-width: 70%;[^}]*line-height: 24px;/);
    expect(rules).toMatch(/\.markdown :not\(pre\) > code \{(?![^}]*border:)[^}]*border-radius: 6px; padding: 1px 6px;/);
    expect(rules).toMatch(/\.worked-for \{[^}]*border-bottom-width: 1px;[^}]*line-height: 21px;/);
  });
  it("draws the composer, the menus, your message and the sidebar's rows with the shared surfaces (tracker #959)", () => {
    const dark = block(':root[data-theme="dark"]');
    expect([dark.get("--canvas"), dark.get("--panel"), dark.get("--chrome")]).toEqual(["#181818", "#171717", "#141414"]);
    expect(rules).toMatch(/\nbutton \{ font: inherit; font-weight: 400;/);
    expect(rules).toMatch(/\.composer-card \{(?![^}]*(border:|transition))[^}]*border-radius: 22px;/);
    expect(rules).not.toMatch(/\.composer-card:focus-within/);
    for (const surface of ["picker", "menu"]) expect(rules).toMatch(new RegExp(`\\n\\.${surface} \\{(?![^}]*border:)[^}]*background: var\\(--menu\\);[^}]*box-shadow: var\\(--shadow-menu\\);`));
    for (const row of ["picker", "menu"]) expect(rules).toMatch(new RegExp(`\\n\\.${row} > button \\{[^}]*border-radius: 15px;[^}]*font-weight: 400;[^}]*transition: none;`));
    expect(rules).toMatch(/\.item\.user \{[^}]*background: var\(--bubble\); color: var\(--on-bubble\); border-radius: 22px;/);
    expect(rules).toMatch(/\.nav-row \{[^}]*border-radius: 12\.5px; font-weight: 400; transition: none; \}/);
    expect(rules).toMatch(/\.thread-row \{(?![^}]*transition)[^}]*border-radius: 12\.5px; \}/);
    expect(rules).toMatch(/\.permission-menu \.warning:is\(button\) :is\(\.picker-name, \.picker-detail, \.icon-svg\) \{ color: var\(--caution\); \}/);
  });
  it("keeps the search palette plain and the Scheduled page's ideas large and quiet (tracker #959)", () => {
    expect(rules).toMatch(/\.dialog\.palette \{ width: min\(520px, 92vw\);/);
    expect(rules).toMatch(/\.palette-field input, \.palette-field input:focus-visible \{[^}]*border: none;[^}]*box-shadow: none; outline: none;/);
    expect(rules).toMatch(/\.palette-option \{[^}]*min-height: 31px;[^}]*font-weight: 400;/);
    expect(rules).toMatch(/\.template-card \{[^}]*min-height: 110px; padding: 20px;[^}]*border-radius: 24px; background: none; \}/);
    expect(rules).toMatch(/\.page-hero h2 \{[^}]*font-size: 18px; font-weight: 400;/);
  });
});
