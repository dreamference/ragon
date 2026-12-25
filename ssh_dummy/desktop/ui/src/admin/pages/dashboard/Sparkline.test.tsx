import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Sparkline } from "./Sparkline";
import { dashboardText } from "./dashboardText";

describe("Sparkline", () => {
  it("renders the empty state with the noSamples text and the label as aria-label", () => {
    const html = render(h(Sparkline, { points: [], label: "CPU" }));
    expect(html).toContain('<span class="admin-sparkline-empty" aria-label="CPU">');
    expect(html).toContain(dashboardText.noSamples);
    expect(html).not.toContain("<svg");
  });

  it("renders a single point as a centered circle with an aria-label", () => {
    const html = render(h(Sparkline, { points: [42], label: "CPU" }));
    expect(html).toContain('<svg class="admin-sparkline" role="img" aria-label="CPU: 42"');
    expect(html).toMatch(/<circle cx="60" cy="16" r="2\.5" fill="currentColor"><\/circle>/);
    expect(html).not.toContain("<polyline");
  });

  it("renders multiple points as a polyline with valid numeric coordinates", () => {
    const html = render(h(Sparkline, { points: [10, 20, 30], label: "CPU" }));
    expect(html).toContain('<svg class="admin-sparkline" role="img" aria-label="CPU: 30"');
    const points = html.match(/points="([^"]*)"/)?.[1] ?? "";
    const pairs = points.trim().split(" ");
    expect(pairs).toHaveLength(3);
    for (const pair of pairs) {
      const [x, y] = pair.split(",").map(Number);
      expect(Number.isFinite(x)).toBe(true);
      expect(Number.isFinite(y)).toBe(true);
    }
    // 10 is the minimum (bottom row), 30 the maximum (top row); x spreads left to right.
    expect(points).toBe("3.0,29.0 60.0,16.0 117.0,3.0");
  });

  it("renders a flat series as a polyline and honours custom width and height", () => {
    const html = render(h(Sparkline, { points: [5, 5], label: "CPU", width: 200, height: 40 }));
    expect(html).toContain('width="200" height="40" viewBox="0 0 200 40"');
    const points = html.match(/points="([^"]*)"/)?.[1] ?? "";
    // Flat series: min === max, so (value - min) / 1 === 0 and both samples sit on the bottom row.
    expect(points).toBe("3.0,37.0 197.0,37.0");
  });
});
