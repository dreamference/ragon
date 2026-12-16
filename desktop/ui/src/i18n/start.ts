// Imported first by main.tsx: the Admin language and its table are in before any text is rendered.
import { loadAdminLocale, resolveAdminLocale, setAdminLocale } from "./index";

const locale = resolveAdminLocale();
try {
  await loadAdminLocale(locale);
  setAdminLocale(locale);
} catch {
  // The table could not be fetched: Admin stays in English rather than mixing languages.
  setAdminLocale("en");
}
