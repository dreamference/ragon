/** A recording stand-in for the editor API: the tests never touch a real editor. */

export interface MockPanel {
  viewType: string;
  title: string;
  column: unknown;
  options: unknown;
  webview: FakeWebview;
  onDidDispose(listener: () => unknown): { dispose(): void };
  dispose(): void;
}

export const registered = {
  views: [] as { id: string; provider: unknown; options: unknown }[],
  commands: new Map<string, () => void>(),
  panels: [] as MockPanel[],
  language: "en",
  configuration: new Map<string, unknown>(),
  workspaceFolders: undefined as { uri: Uri; name?: string; index?: number }[] | undefined,
};

export class FakeWebview {
  options: unknown = undefined;
  html = "";
  cspSource = "vscode-resource:";
  readonly posted: unknown[] = [];
  private readonly listeners = new Set<(message: unknown) => unknown>();

  asWebviewUri(uri: Uri): Uri {
    return new Uri(`vscode-resource:${uri.path}`);
  }

  postMessage(message: unknown): Promise<boolean> {
    this.posted.push(message);
    return Promise.resolve(true);
  }

  onDidReceiveMessage(listener: (message: unknown) => unknown): { dispose(): void } {
    this.listeners.add(listener);
    return {
      dispose: () => {
        this.listeners.delete(listener);
      },
    };
  }

  receive(message: unknown): void {
    for (const listener of [...this.listeners]) listener(message);
  }

  get listenerCount(): number {
    return this.listeners.size;
  }
}

export class FakeWebviewView {
  readonly webview = new FakeWebview();
  private readonly disposeListeners = new Set<() => unknown>();

  onDidDispose(listener: () => unknown): { dispose(): void } {
    this.disposeListeners.add(listener);
    return {
      dispose: () => {
        this.disposeListeners.delete(listener);
      },
    };
  }

  dispose(): void {
    for (const listener of [...this.disposeListeners]) listener();
  }
}

export class Uri {
  constructor(readonly path: string) {}
  get fsPath(): string {
    return this.path;
  }
  static joinPath(base: Uri, ...parts: string[]): Uri {
    return new Uri([base.path, ...parts].join("/"));
  }
  toString(): string {
    return this.path;
  }
}

export const ViewColumn = { Beside: -2 } as const;

export const messages: { message: string; items: string[] }[] = [];
export let nextChoice: string | undefined;
export function answerWith(choice: string | undefined): void { nextChoice = choice; }
export const env = {
  remoteName: undefined as string | undefined,
  clipboard: { text: "", async writeText(text: string) { this.text = text; } },
  get language(): string {
    return registered.language;
  },
};

export const workspace = {
  get workspaceFolders(): { uri: Uri; name?: string; index?: number }[] | undefined {
    return registered.workspaceFolders;
  },
  getConfiguration(section?: string) {
    return {
      get<T>(key: string): T | undefined {
        const fullKey = section ? `${section}.${key}` : key;
        return registered.configuration.get(fullKey) as T | undefined;
      },
    };
  },
};

export const window = {
  async showInformationMessage(message: string, ...items: string[]) {
    messages.push({ message, items });
    return nextChoice;
  },
  registerWebviewViewProvider(id: string, provider: unknown, options: unknown) {
    registered.views.push({ id, provider, options });
    return { dispose() {} };
  },
  createWebviewPanel(viewType: string, title: string, column: unknown, options: unknown): MockPanel {
    const disposeListeners = new Set<() => unknown>();
    const panel: MockPanel = {
      viewType,
      title,
      column,
      options,
      webview: new FakeWebview(),
      onDidDispose(listener) {
        disposeListeners.add(listener);
        return {
          dispose() {
            disposeListeners.delete(listener);
          },
        };
      },
      dispose() {
        for (const listener of [...disposeListeners]) listener();
      },
    };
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
  env.remoteName = undefined;
  env.clipboard.text = "";
  messages.length = 0;
  nextChoice = undefined;
  registered.views.length = 0;
  registered.commands.clear();
  registered.panels.length = 0;
  registered.language = "en";
  registered.configuration.clear();
  registered.workspaceFolders = undefined;
}
