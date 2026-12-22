import { describe, expect, it } from "vitest";
import { adminLocales } from ".";
import { desktopLabel, desktopLanguagesEnabled } from "./desktop";
import { desktopMessages } from "./desktopMessages";

describe("desktop languages", () => {
  it("needs the boolean desktop_languages switch to leave English", () => {
    expect(desktopLanguagesEnabled(null)).toBe(false);
    expect(desktopLanguagesEnabled({ features: {} })).toBe(false);
    expect(desktopLanguagesEnabled({ features: { desktop_languages: false } })).toBe(false);
    expect(desktopLanguagesEnabled({ features: { desktop_languages: "true" } })).toBe(false);
    expect(desktopLanguagesEnabled({ features: { desktop_languages: true } })).toBe(true);
    expect(desktopLabel("newChat", null)).toBe("New chat");
  });

  it("bundles all checked messages for every Admin locale", () => {
    expect(Object.keys(desktopMessages).sort()).toEqual([...adminLocales].sort());
    const english = Object.entries(desktopMessages.en) as [keyof typeof desktopMessages.en, string][];
    for (const locale of adminLocales.filter(code => code !== "en")) {
      expect(Object.keys(desktopMessages[locale]).sort()).toEqual(Object.keys(desktopMessages.en).sort());
      for (const [key, source] of english) {
        const translated = desktopLabel(key, locale);
        expect(translated, `${locale}:${key}`).toMatch(/\S/);
        // French shares this word with English. Nigerian Pidgin is English-lexified.
        if (locale === "pcm" || (locale === "fr" && ["questions", "appearance", "message"].includes(key))) continue;
        expect(translated.toLowerCase(), `${locale}:${key}`).not.toBe(source.toLowerCase());
      }
    }
  });
});
