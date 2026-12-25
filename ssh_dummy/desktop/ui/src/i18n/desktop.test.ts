import { describe, expect, it } from "vitest";
import { adminLocales } from ".";
import { desktopLabel, desktopLanguagesEnabled } from "./desktop";
import { desktopMessages } from "./desktopMessages";
import { placeholders } from "./placeholders";

const sameWord: Partial<Record<string, string[]>> = {
  de: ["status", "keyPlaceTerminal"],
  es: ["groupGeneral", "keyPlaceTerminal", "pageHooks", "sizeMini", "sshAlias", "importPlugins", "fromPlugin"],
  fr: ["questions", "appearance", "message", "documentation", "services", "keyPlaceTerminal", "pageConfiguration", "pageNotifications", "pageHooks", "pageAgents", "themeMode", "accent", "sizeMini", "sshAlias", "actions", "sshPort", "importInstructions", "importPlugins", "fromPlugin"],
  id: ["status", "model", "folder", "keyPlaceTerminal", "keyPlaceFile", "editKey", "editThisKey", "themeMode", "sizeMini", "sshAlias", "sshPort", "nodeById", "dataCard", "fromPlugin"],
  pt: ["keyPlaceTerminal", "pageHooks", "sizeMini", "sshAlias", "importPlugins", "fromPlugin"],
  sw: ["dataCard"],
  tr: ["model", "keyPlaceTerminal"],
  vi: ["keyPlaceTerminal"],
};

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
        expect(translated.match(placeholders)?.sort(), `${locale}:${key}`).toEqual(source.match(placeholders)?.sort());
        // These words are the same in both languages, and Git is a name. Nigerian Pidgin is English-lexified.
        if (locale === "pcm" || key === "pageGit" || sameWord[locale]?.includes(key)) continue;
        expect(translated.toLowerCase(), `${locale}:${key}`).not.toBe(source.toLowerCase());
      }
    }
  });
});
