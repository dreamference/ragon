// Awaited by main.tsx before it imports the app: the Admin language and its table are in before any text module is evaluated.
import { loadAdminLocale, resolveAdminLocale, setAdminLocale } from "./index";

async function start(): Promise<void> {
  const locale = resolveAdminLocale();
  try {
    await loadAdminLocale(locale);
    setAdminLocale(locale);
  } catch {
    // The table could not be fetched: Admin stays in English rather than mixing languages.
    setAdminLocale("en");
  }
}

/** Settles (never rejects) once the language is chosen and its table loaded, or English was kept. */
export const adminLanguageReady: Promise<void> = start();
