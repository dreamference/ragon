/** The webview's page and its content security policy (spec §3.3). */

import { languageOf, RTL, stringsFor } from "./strings";

/** The folder, inside the extension, that holds the only files the webview may load. */
export const MEDIA_DIR = "media";
export const SCRIPT_FILE = "main.js";
export const STYLE_FILE = "main.css";
export const PRELOAD_FILE = "preload.js";

/**
 * The policy: nothing by default; scripts, styles, fonts and images only from the extension's own
 * `media/` folder through the editor's webview resource scheme. There is no `connect-src`: the
 * webview can talk only to the extension host.
 *
 * @param cspSource The editor's webview resource origin (`webview.cspSource`).
 */
export function contentSecurityPolicy(cspSource: string): string {
  return [
    "default-src 'none'",
    `script-src ${cspSource}`,
    `style-src ${cspSource}`,
    `font-src ${cspSource}`,
    `img-src ${cspSource}`,
  ].join("; ");
}

/**
 * The webview's HTML.
 *
 * @param cspSource The editor's webview resource origin.
 * @param scriptUri The webview URI of `media/main.js`.
 * @param styleUri The webview URI of `media/main.css`.
 * @param language The editor's UI language id; English when absent or not one of the 20.
 * @param preloadUri The webview URI of `media/preload.js`, the page's bridge to the extension host.
 */
export function webviewHtml(cspSource: string, scriptUri: string, styleUri: string, language?: string, preloadUri?: string): string {
  const lang = languageOf(language);
  const text = stringsFor(language);
  const direction = RTL.includes(lang) ? ' dir="rtl"' : "";
  return [
    "<!DOCTYPE html>",
    `<html lang="${lang}"${direction}>`,
    "<head>",
    '<meta charset="utf-8">',
    `<meta http-equiv="Content-Security-Policy" content="${contentSecurityPolicy(cspSource)}">`,
    `<link rel="stylesheet" href="${styleUri}">`,
    `<title>${text.panelTitle}</title>`,
    "</head>",
    `<body><div id="root" lang="en" dir="ltr"><div lang="${lang}"${direction}>${text.emptyBundle}</div></div>${preloadUri ? `<script src="${preloadUri}"></script>` : ""}<script src="${scriptUri}"></script></body>`,
    "</html>",
  ].join("\n");
}
