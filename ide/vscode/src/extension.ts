/** Ragon's VS Code extension: entry point. Registers the panel view and the editor tab. */

import * as vscode from "vscode";
import { spawn } from "node:child_process";
import { isExecutableFile, offerInstall, startup, type Startup } from "./container";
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

/** A running `ragon app-server` child: the part of a process the extension uses. */
export interface Child {
  kill(): unknown;
}

/** Starts the child; the extension passes the real one, tests a stand-in. No environment is added or changed. */
export type Spawner = (ragon: string, args: string[]) => Child;

const realSpawner: Spawner = (ragon, args) => spawn(ragon, args, { stdio: ["pipe", "pipe", "pipe"] });

/** The arguments of the shared app-server startup. */
export const APP_SERVER_ARGS: readonly string[] = ["app-server"];

/**
 * Looks `ragon` up on this machine (the container's, in a container). Without it nothing is started and a
 * container gets the install offer (IE-3); with it, returns the binary the lookup found.
 */
function checkContainer(): string | undefined {
  const result: Startup | undefined = startup(vscode.env.remoteName, { env: process.env, isExecutable: isExecutableFile });
  if (result?.kind === "ready") return result.ragon;
  if (result?.kind === "install-offer") {
    void offerInstall(
      {
        offer: (message, action) => vscode.window.showInformationMessage(message, action),
        copy: (text) => vscode.env.clipboard.writeText(text),
      },
      STRINGS.containerNoRagon,
      STRINGS.copyInstallCommand,
    );
  }
  return undefined;
}

/** Activates the extension: the side-bar view and the command that opens the same page as an editor tab. */
export function activate(context: vscode.ExtensionContext, spawner: Spawner = realSpawner): void {
  const ragon = checkContainer();
  const provider: vscode.WebviewViewProvider = {
    resolveWebviewView(view) {
      fill(view.webview, context.extensionUri);
      // The session starts only on a successful lookup, with the binary the lookup found.
      if (ragon === undefined) return;
      const child = spawner(ragon, [...APP_SERVER_ARGS]);
      view.onDidDispose?.(() => child.kill());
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
