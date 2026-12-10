/** Ragon's VS Code extension: entry point. Registers the panel view and the editor tab. */

import { execFile } from "node:child_process";
import * as vscode from "vscode";
import { createSessionGate, type SessionHost } from "./session";
import { STRINGS } from "./strings";
import { MEDIA_DIR, SCRIPT_FILE, STYLE_FILE, webviewHtml } from "./webview";

export const VIEW_ID = "ragon.panel";
export const OPEN_TAB_COMMAND = "ragon.openInTab";
export const TAB_VIEW_TYPE = "ragon.tab";

/** Points a webview at the extension's `media/` folder and fills it with the (empty) bundle's page. */
function fill(webview: vscode.Webview, extensionUri: vscode.Uri): void {
  const media = vscode.Uri.joinPath(extensionUri, MEDIA_DIR);
  webview.options = { enableScripts: true, localResourceRoots: [media] };
  const script = webview.asWebviewUri(vscode.Uri.joinPath(media, SCRIPT_FILE)).toString();
  const style = webview.asWebviewUri(vscode.Uri.joinPath(media, STYLE_FILE)).toString();
  webview.html = webviewHtml(webview.cspSource, script, style);
}

/** Asks the installed `ragon` for its version: no shell, a short timeout, a small output cap; the last line is the answer. */
function readRagonVersion(): Promise<string | null> {
  return new Promise((resolve, reject) => {
    execFile("ragon", ["--version"], { timeout: 5000, maxBuffer: 4096, windowsHide: true }, (error, stdout) => {
      if (error) return reject(error);
      resolve(stdout.trim().split("\n").pop() ?? null);
    });
  });
}

const defaultHost = (): SessionHost => ({
  readVersion: readRagonVersion,
  showWarning: (message) => void vscode.window.showWarningMessage(message),
  showError: (message) => void vscode.window.showErrorMessage(message),
});

/**
 * Activates the extension: the side-bar view and the command that opens the same page as an editor tab.
 * Both load the page only after the version check lets the session start; on a refusal they stay empty.
 */
export function activate(context: vscode.ExtensionContext, host: SessionHost = defaultHost()): void {
  const mayStart = createSessionGate(host);
  const provider: vscode.WebviewViewProvider = {
    async resolveWebviewView(view) {
      if (await mayStart()) fill(view.webview, context.extensionUri);
    },
  };
  context.subscriptions.push(
    vscode.window.registerWebviewViewProvider(VIEW_ID, provider, { webviewOptions: { retainContextWhenHidden: true } }),
    vscode.commands.registerCommand(OPEN_TAB_COMMAND, async () => {
      if (!(await mayStart())) return;
      const panel = vscode.window.createWebviewPanel(TAB_VIEW_TYPE, STRINGS.tabTitle, vscode.ViewColumn.Beside, {
        enableScripts: true,
        retainContextWhenHidden: true,
      });
      fill(panel.webview, context.extensionUri);
    }),
  );
}

export function deactivate(): void {
  // The subscriptions the context holds are disposed by the editor.
}
