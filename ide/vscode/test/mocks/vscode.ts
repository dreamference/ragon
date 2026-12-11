/** A recording stand-in for the editor API: the tests never touch a real editor. */

export const registered = {
  views: [] as { id: string; provider: unknown; options: unknown }[],
  commands: new Map<string, () => void>(),
  panels: [] as { viewType: string; title: string; column: unknown; options: unknown; webview: FakeWebview }[],
};

export class FakeWebview {
  options: unknown = undefined;
  html = "";
  cspSource = "vscode-resource:";
  asWebviewUri(uri: Uri): Uri {
    return new Uri(`vscode-resource:${uri.path}`);
  }
}

export class Uri {
  constructor(readonly path: string) {}
  static joinPath(base: Uri, ...parts: string[]): Uri {
    return new Uri([base.path, ...parts].join("/"));
  }
  toString(): string {
    return this.path;
  }
}

export const ViewColumn = { Beside: -2 } as const;

export const window = {
  registerWebviewViewProvider(id: string, provider: unknown, options: unknown) {
    registered.views.push({ id, provider, options });
    return { dispose() {} };
  },
  createWebviewPanel(viewType: string, title: string, column: unknown, options: unknown) {
    const panel = { viewType, title, column, options, webview: new FakeWebview() };
    registered.panels.push(panel);
    return panel;
  },
};

export const commands = {
  registerCommand(id: string, callback: () => void) {
    registered.commands.set(id, callback);
    return { dispose() {} };
  },
};

/** `workspaceFolders` is undefined (no folder open) until a test sets it. */
export const workspace = {
  workspaceFolders: undefined as { uri: { fsPath: string } }[] | undefined,
  asRelativePath: (uri: { fsPath: string }) => uri.fsPath,
};

export function reset(): void {
  workspace.workspaceFolders = undefined;
  registered.views.length = 0;
  registered.commands.clear();
  registered.panels.length = 0;
}
