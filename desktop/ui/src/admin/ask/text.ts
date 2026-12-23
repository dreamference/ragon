// The box's strings live in the 20 Admin catalogs (desktop/ui/i18n/*.json, keys admin.ask.*).
import { createElement, Fragment, type ReactNode } from "react";
import { createAdminI18n, type AdminMessage } from "../../i18n";

export type AskKey = Extract<AdminMessage, `admin.ask.${string}`>;
export type AskT = (key: AskKey, values?: Readonly<Record<string, string | number>>) => string;

export function askText(locale?: Parameters<typeof createAdminI18n>[0]) {
  const i18n = createAdminI18n(locale);
  return { t: i18n.t as AskT, attributes: i18n.attributes, locale: i18n.locale };
}

/** A placeholder value that cannot occur in a catalog string. */
export const mark = "\u0000";

/** Put a runtime value (a node or page name) into a translated sentence as an isolated run (<bdi>). */
export function isolate(sentence: string, value: string): ReactNode {
  const parts = sentence.split(mark);
  return createElement(Fragment, null, ...parts.flatMap((part, index) =>
    index === 0 ? [part] : [createElement("bdi", { key: index }, value), part]));
}

/** The keys Alt+Shift+A, named as the platform names them. */
export function shortcutKeys(platform = typeof navigator === "undefined" ? "" : navigator.platform): string {
  return /Mac|iPhone|iPad/.test(platform) ? "Option+Shift+A" : "Alt+Shift+A";
}
