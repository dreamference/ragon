import { useState } from "react";
import {
  adminLanguageNames, adminLocaleAttributes, adminLocales, isAdminLocale, resolveAdminLocale,
  storeAdminLanguage, storedAdminLanguage, type AdminLocale,
} from "../i18n";
import { en } from "./english";

/**
 * Admin Settings › Language: this device's explicit choice, or the browser's languages (the website's rule).
 * The page reloads so every text, number and date is shown again in the chosen language.
 */
export function LanguageSettings({ reload = () => location.reload() }: { reload?(): void }) {
  const [choice, setChoice] = useState<AdminLocale | "">(storedAdminLanguage() ?? "");
  const browser = resolveAdminLocale(undefined, null);
  return <section className="admin-language" aria-labelledby="admin-language-title">
    <h2 id="admin-language-title">{en.language}</h2>
    <label>{en.languageLabel} <select value={choice} onChange={event => {
      const next = event.target.value;
      const locale = isAdminLocale(next) ? next : null;
      setChoice(locale ?? "");
      storeAdminLanguage(locale);
      reload();
    }}>
      <option value="">{en.languageAutomatic(adminLanguageNames[browser])}</option>
      {adminLocales.map(code => <option key={code} value={code} lang={adminLocaleAttributes(code).lang}
        dir={adminLocaleAttributes(code).dir}>{adminLanguageNames[code]}</option>)}
    </select></label>
    <p>{en.languageHelp}</p>
  </section>;
}
