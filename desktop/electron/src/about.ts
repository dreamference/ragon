// Help › About: a small window (380x335) with the app's name, its version and an OK button, drawn
// by us in the app's own colours. The page is a data: URL with a script-free body (the OK button is a
// form-less link the window's close handler answers), so nothing is fetched and nothing runs.

import { BrowserWindow } from "electron";

import { CANVAS, windowColours, type Theme } from "./theme";

export const ABOUT_SIZE = { width: 380, height: 335 } as const;

/** The text of a field made safe to sit inside the page's markup. */
export function escapeHtml(text: string): string {
  return text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
}

/** The about page: the name, "Version x", the maker and an OK button that asks the window to close. */
export function aboutHtml(name: string, version: string, theme: Theme): string {
  const dark = theme === "dark";
  const text = dark ? "#ececec" : "#1f1f1f";
  const muted = dark ? "#9b9b9b" : "#6b6b6b";
  const button = dark ? "#ececec" : "#1f1f1f";
  const onButton = dark ? "#1f1f1f" : "#ffffff";
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>About ${escapeHtml(name)}</title>
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'">
<style>
html,body{margin:0;height:100%;background:${CANVAS[theme]};color:${text};font:14px system-ui,sans-serif}
main{height:100%;box-sizing:border-box;padding:40px 32px 28px;display:flex;flex-direction:column;align-items:center;text-align:center;gap:6px}
h1{margin:12px 0 0;font-size:22px;font-weight:600}
p{margin:0;color:${muted}}
a.ok{margin-top:auto;display:block;width:100%;box-sizing:border-box;padding:9px 0;border-radius:9999px;background:${button};color:${onButton};text-decoration:none;font-weight:500}
a.ok:focus{outline:2px solid ${muted};outline-offset:2px}
</style></head><body><main role="document">
<h1>${escapeHtml(name)}</h1><p>Version ${escapeHtml(version)}</p><p>Dreamference</p>
<a class="ok" href="about:blank#close" autofocus>OK</a></main></body></html>`;
}

/** The data: URL a window loads for the page. */
export function aboutUrl(name: string, version: string, theme: Theme): string {
  return `data:text/html;charset=utf-8,${encodeURIComponent(aboutHtml(name, version, theme))}`;
}

/** Opens the About window: no preload, renderer sandbox, no Node; OK, Escape or its close box end it. */
export function openAbout(name: string, version: string, theme: Theme, parent?: BrowserWindow): BrowserWindow {
  const window = new BrowserWindow({
    ...ABOUT_SIZE,
    parent,
    resizable: false,
    minimizable: false,
    maximizable: false,
    fullscreenable: false,
    autoHideMenuBar: true,
    title: `About ${name}`,
    backgroundColor: windowColours(theme).backgroundColor,
    webPreferences: { sandbox: true, contextIsolation: true, nodeIntegration: false },
  });
  window.removeMenu();
  window.webContents.setWindowOpenHandler(() => ({ action: "deny" }));
  window.webContents.on("will-navigate", (event) => {
    event.preventDefault();
    window.close();
  });
  window.webContents.on("before-input-event", (event, input) => {
    if (input.type === "keyDown" && input.key === "Escape") {
      event.preventDefault();
      window.close();
    }
  });
  void window.loadURL(aboutUrl(name, version, theme));
  return window;
}
