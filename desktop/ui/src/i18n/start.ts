// Awaited by main.tsx before it imports the app: the Admin language and its table are in before any text module is evaluated.
import { loadAdminLocale, resolveAdminLocale, setAdminLocale, storeAdminLanguage, storedAdminLanguage } from "./index";

async function start(): Promise<void> {
  // A choice that survives in only one of its two stores is written back to both.
  const explicit = storedAdminLanguage();
  if (explicit) storeAdminLanguage(explicit);
  const locale = resolveAdminLocale(undefined, explicit);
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
