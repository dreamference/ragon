import { describe, expect, it } from "vitest";
import { luminance, minimum, pairs, ratio, tokens } from "./contrast";

const css = `
:root {
  --canvas: #f7f7f5;
  --panel: #ffffff;
  --text: #1a1a1a;
  --muted: #6b6b6b;
  --accent: #2563eb;
  --accent-text: #2563eb;
  --on-accent: #ffffff;
}
:root[data-theme="dark"] {
  --canvas: #0f0f0f;
  --panel: #1a1a1a;
  --text: #e5e5e5;
  --muted: #9a9a9a;
  --accent: #60a5fa;
  --accent-text: #60a5fa;
  --on-accent: #0f0f0f;
}
`;

describe("WCAG contrast of the palette tokens", () => {
  it("computes luminance from 0 (black) to ~1 (white)", () => {
    expect(luminance("#000000")).toBe(0);
    expect(luminance("#ffffff")).toBeCloseTo(1, 5);
  });

  it("gives ~21 for black on white and is symmetric", () => {
    expect(ratio("#000000", "#ffffff")).toBeCloseTo(21, 0);
    expect(ratio("#2563eb", "#f7f7f5")).toBe(ratio("#f7f7f5", "#2563eb"));
    expect(ratio("#6b6b6b", "#ffffff")).toBe(ratio("#ffffff", "#6b6b6b"));
  });

  it("reads the light tokens from :root", () => {
    const light = tokens(css, "light");
    expect(light).toEqual({
      "--canvas": "#f7f7f5",
      "--panel": "#ffffff",
      "--text": "#1a1a1a",
      "--muted": "#6b6b6b",
      "--accent": "#2563eb",
      "--accent-text": "#2563eb",
      "--on-accent": "#ffffff",
    });
  });

  it("merges the dark overrides from :root[data-theme='dark']", () => {
    const dark = tokens(css, "dark");
    expect(dark["--canvas"]).toBe("#0f0f0f");
    expect(dark["--panel"]).toBe("#1a1a1a");
    expect(dark["--text"]).toBe("#e5e5e5");
    // A token the dark block does not override keeps the :root value.
    expect(Object.keys(dark)).toEqual(Object.keys(tokens(css, "light")));
  });

  it("pins the minimum ratio and ships real token pairs", () => {
    expect(minimum).toBe(4.5);
    expect(pairs.length).toBeGreaterThan(0);
  });
});
