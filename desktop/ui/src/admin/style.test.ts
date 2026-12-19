// The Admin UI is styled from the shared design sheet's tokens (ragon-rs/web/static/design.css) and defines none of its own.
import { describe, expect, it } from "vitest";
import adminCss from "./admin.css?raw";
import shell from "./AdminShell.tsx?raw";
import stylesCss from "../../../../ragon-rs/web/static/design.css?raw";

describe("admin style", () => {
  it("is loaded beside the shared stylesheet and declares no custom properties", () => {
    expect(shell).toContain('import "./admin.css"');
    expect(adminCss).not.toMatch(/--[a-z][a-z0-9-]*\s*:/);
  });
  it("uses no literal colours", () => {
    expect(adminCss).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
    expect(adminCss).not.toMatch(/\b(rgba?|hsla?|oklch|color-mix)\(/);
  });
  it("only references tokens the shared stylesheet defines", () => {
    const used = new Set([...adminCss.matchAll(/var\((--[a-z0-9-]+)/g)].map(m => m[1]));
    for (const name of used) expect(stylesCss, name).toContain(`${name}:`);
  });
});
