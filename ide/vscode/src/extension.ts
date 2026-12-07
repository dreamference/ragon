/** Ragon's VS Code extension: entry point. Registers the panel view and the editor tab. */

import * as vscode from "vscode";
import { accessSync, constants } from "node:fs";
import { offerInstall, startup } from "./container";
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

/** In a container without `ragon`, offers the install command and starts nothing (IE-3). */
function checkContainer(): void {
  const result = startup(vscode.env.remoteName, {
    env: process.env,
    isExecutable: (path) => {
      try {
        accessSync(path, constants.X_OK);
        return true;
      } catch {
        return false;
      }
    },
  });
  if (result?.kind !== "install-offer") return;
  void offerInstall(
    {
      offer: (message, action) => vscode.window.showInformationMessage(message, action),
      copy: (text) => vscode.env.clipboard.writeText(text),
    },
    STRINGS.containerNoRagon,
    STRINGS.copyInstallCommand,
  );
}

/** Activates the extension: the side-bar view and the command that opens the same page as an editor tab. */
export function activate(context: vscode.ExtensionContext): void {
  checkContainer();
  const provider: vscode.WebviewViewProvider = {
    resolveWebviewView(view) {
      fill(view.webview, context.extensionUri);
    },
  };
  context.subscriptions.push(
    vscode.window.registerWebviewViewProvider(VIEW_ID, provider, { webviewOptions: { retainContextWhenHidden: true } }),
    vscode.commands.registerCommand(OPEN_TAB_COMMAND, () => {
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
