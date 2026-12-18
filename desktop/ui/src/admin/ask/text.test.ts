import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { loadAdminLocale } from "../../i18n";
import { askText, isolate, mark, shortcutKeys, type AskKey, type AskT } from "./text";

describe("askText", () => {
  beforeAll(() => Promise.all((["ar", "fr"] as const).map(loadAdminLocale)).then(() => undefined));

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("returns localized strings, placeholder formatting, and container attributes", () => {
    const en = askText("en");
    const translate: AskT = en.t;
    const titleKey: AskKey = "admin.ask.title";

    expect(en.locale).toBe("en");
    expect(en.attributes).toEqual({ lang: "en", dir: "ltr" });
    expect(translate(titleKey)).toBe("Ask Ragon");
    expect(translate("admin.ask.bytes", { used: 24, limit: 512 })).toBe("24 of 512 bytes");
    expect(translate("admin.ask.context", { area: "Jobs", node: "node-1" })).toBe("Context: Jobs on node-1");
    expect(render(h("section", en.attributes, translate(titleKey)))).toBe('<section lang="en" dir="ltr">Ask Ragon</section>');
  });

  it("sets right-to-left and script-tagged attributes for non-English catalogs", () => {
    const ar = askText("ar");
    const ur = askText("ur");
    const zh = askText("zh");

    expect(ar.locale).toBe("ar");
    expect(ar.attributes).toEqual({ lang: "ar", dir: "rtl" });
    expect(ar.t("admin.ask.title")).toBe("اسأل Ragon");
    expect(render(h("section", ar.attributes, ar.t("admin.ask.title")))).toBe('<section lang="ar" dir="rtl">اسأل Ragon</section>');
    expect(ur.attributes).toEqual({ lang: "ur", dir: "rtl" });
    expect(zh.attributes).toEqual({ lang: "zh-Hans", dir: "ltr" });
  });

  it("resolves the default locale from navigator preferences and falls back to English", () => {
    vi.stubGlobal("navigator", { languages: ["fr-CA", "en-US"] });
    const fr = askText();
    expect(fr.locale).toBe("fr");
    expect(fr.attributes).toEqual({ lang: "fr", dir: "ltr" });
    expect(fr.t("admin.ask.title")).toBe("Demander à Ragon");

    vi.stubGlobal("navigator", { languages: ["ko-KR"], language: "ko-KR" });
    expect(askText().locale).toBe("en");

    vi.stubGlobal("navigator", undefined);
    expect(askText().locale).toBe("en");
  });

  it("throws when a catalog message requires a placeholder that was not provided", () => {
    const { t } = askText("en");
    expect(() => t("admin.ask.shortcut")).toThrow(/Missing placeholder keys for admin\.ask\.shortcut/);
  });
});

describe("isolate", () => {
  it("exposes the NUL sentinel mark and leaves plain sentences without bdi tags", () => {
    expect(mark).toBe("\u0000");
    expect(render(h("p", null, isolate("Plain status line", "node-1")))).toBe("<p>Plain status line</p>");
  });

  it("wraps runtime values in escaped bdi elements across single and repeated marks", () => {
    const { t } = askText("en");
    const single = isolate(t("admin.ask.field", { field: mark }), "Queue <1> & 2");
    expect(render(h("p", null, single))).toBe("<p>Selected field: <bdi>Queue &lt;1&gt; &amp; 2</bdi></p>");

    const repeated = isolate(`${mark} -> ${mark}!`, "node-1");
    expect(render(h("span", null, repeated))).toBe("<span><bdi>node-1</bdi> -&gt; <bdi>node-1</bdi>!</span>");
  });
});

describe("shortcutKeys", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("returns Option+Shift+A on Apple platforms and Alt+Shift+A elsewhere", () => {
    for (const apple of ["MacIntel", "MacARM", "iPhone", "iPad"]) {
      expect(shortcutKeys(apple)).toBe("Option+Shift+A");
    }
    for (const other of ["Win32", "Linux x86_64", ""]) {
      expect(shortcutKeys(other)).toBe("Alt+Shift+A");
    }
  });

  it("reads navigator.platform by default when no explicit platform is passed", () => {
    vi.stubGlobal("navigator", { platform: "MacIntel" });
    expect(shortcutKeys()).toBe("Option+Shift+A");

    vi.stubGlobal("navigator", { platform: "Linux x86_64" });
    expect(shortcutKeys()).toBe("Alt+Shift+A");

    vi.stubGlobal("navigator", undefined);
    expect(shortcutKeys()).toBe("Alt+Shift+A");
  });
});
