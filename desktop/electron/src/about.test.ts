import { describe, expect, it } from "vitest";

import { ABOUT_SIZE, aboutHtml, aboutUrl, escapeHtml } from "./about";

describe("the About window", () => {
  it("is 380 by 335", () => {
    expect(ABOUT_SIZE).toEqual({ width: 380, height: 335 });
  });
  it("names the app, its version and an OK button", () => {
    const page = aboutHtml("Ragon", "1.2.3", "light");
    expect(page).toContain("<h1>Ragon</h1>");
    expect(page).toContain("Version 1.2.3");
    expect(page).toContain(">OK<");
  });
  it("escapes what it is given and carries no script", () => {
    const page = aboutHtml("<b>x</b>", "\"1\"", "dark");
    expect(page).not.toContain("<b>x");
    expect(page).not.toContain("<script");
    expect(escapeHtml("a&b")).toBe("a&amp;b");
  });
  it("takes the canvas of its theme", () => {
    expect(aboutHtml("R", "1", "dark")).toContain("#212121");
    expect(aboutHtml("R", "1", "light")).toContain("#ffffff");
    expect(aboutUrl("R", "1", "dark").startsWith("data:text/html")).toBe(true);
  });
});
