import { createContext, Fragment, useContext, useEffect, useState, type ReactNode } from "react";
import { desktopMessages, type DesktopMessage } from "./desktopMessages";
import {
  adminLanguageNames, adminLocale, adminLocaleAttributes, adminLocales, createAdminI18n, formatNumber, isAdminLocale,
  LANGUAGE_KEY, loadAdminLocale, resolveAdminLocale, storeAdminLanguage, storedAdminLanguage,
  type AdminLocale, type AdminMessage,
} from ".";

export const DesktopLanguage = createContext<AdminLocale | null>(null);

export function desktopLanguagesEnabled(config: Record<string, unknown> | null): boolean {
  const features = config?.features as Record<string, unknown> | undefined;
  return features?.desktop_languages === true;
}

export function desktopLabel(key: DesktopMessage, locale: AdminLocale | null): string {
  return desktopMessages[locale ?? "en"][key];
}

/** A number as the chosen language writes it, with the digits its website uses; none chosen: the system's way. */
export function desktopNumber(value: number, locale: AdminLocale | null | undefined): string {
  return locale ? formatNumber(locale, value) : value.toLocaleString();
}

/** A text with its `{name}` places filled in. */
export function desktopLine(key: DesktopMessage, locale: AdminLocale | null, values: Record<string, string | number>): string {
  return desktopLabel(key, locale).replace(/\{([A-Za-z]+)\}/g, (place, name: string) => String(values[name] ?? place));
}

/** A text whose `{name}` places hold elements (a bold word, a command in code letters). */
export function withParts(text: string, parts: Record<string, ReactNode>): ReactNode {
  return text.split(/\{([A-Za-z]+)\}/).map((piece, index) => <Fragment key={index}>{index % 2 ? parts[piece] : piece}</Fragment>);
}

export function useDesktopText() {
  const locale = useContext(DesktopLanguage);
  const admin = createAdminI18n(locale ?? "en");
  return {
    locale,
    text: (key: DesktopMessage) => desktopLabel(key, locale),
    line: (key: DesktopMessage, values: Record<string, string | number>) => desktopLine(key, locale, values),
    shared: (key: AdminMessage) => admin.t(key),
  };
}

/** The Admin preference belongs to the whole app profile. A storage event reaches the other windows. */
export function useDesktopLanguage(enabled: boolean) {
  const [locale, setLocale] = useState(adminLocale);
  const [choice, setChoice] = useState(storedAdminLanguage);

  useEffect(() => {
    if (!enabled) return;
    let active = true;
    let latest = 0;
    async function refresh() {
      const request = ++latest;
      const explicit = storedAdminLanguage();
      setChoice(explicit);
      let next = resolveAdminLocale(undefined, explicit);
      try {
        await loadAdminLocale(next);
      } catch {
        next = "en";
      }
      if (!active || request !== latest) return;
      setLocale(next);
    }
    const storage = (event: StorageEvent) => {
      if (event.key === LANGUAGE_KEY || event.key === null) void refresh();
    };
    window.addEventListener("storage", storage);
    window.addEventListener("languagechange", refresh);
    window.addEventListener("ragon:language", refresh);
    void refresh();
    return () => {
      active = false;
      window.removeEventListener("storage", storage);
      window.removeEventListener("languagechange", refresh);
      window.removeEventListener("ragon:language", refresh);
    };
  }, [enabled]);

  return { locale: enabled ? locale : null, choice };
}

const desktopLocaleOrder: readonly AdminLocale[] = ["en", "pt", ...adminLocales.filter(code => code !== "en" && code !== "pt")];

export function DesktopLanguageSetting({ choice }: { choice: AdminLocale | null }) {
  const { text, shared } = useDesktopText();
  return <label className="field">{shared("admin.shell.en.language")} <select value={choice ?? ""} onChange={(event) => {
    const next = event.target.value;
    storeAdminLanguage(isAdminLocale(next) ? next : null);
    window.dispatchEvent(new Event("ragon:language"));
  }}>
    <option value="">{text("automatic")}</option>
    {desktopLocaleOrder.map(code => <option key={code} value={code} {...adminLocaleAttributes(code)}>{adminLanguageNames[code]}</option>)}
  </select></label>;
}
