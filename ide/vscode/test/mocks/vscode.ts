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

export const shown = { warnings: [] as string[], errors: [] as string[] };

export const window = {
  showWarningMessage(message: string) {
    shown.warnings.push(message);
  },
  showErrorMessage(message: string) {
    shown.errors.push(message);
  },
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

export function reset(): void {
  registered.views.length = 0;
  registered.commands.clear();
  registered.panels.length = 0;
  shown.warnings.length = 0;
  shown.errors.length = 0;
}
