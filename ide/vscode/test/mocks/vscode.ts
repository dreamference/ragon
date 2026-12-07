/** A recording stand-in for the editor API: the tests never touch a real editor. */

type Listener<T> = (event: T) => unknown;

export interface Disposable {
  dispose(): void;
}

export class EventEmitter<T> {
  private readonly listeners = new Set<Listener<T>>();

  readonly event = (listener: Listener<T>): Disposable => {
    this.listeners.add(listener);
    return {
      dispose: () => {
        this.listeners.delete(listener);
      },
    };
  };

  fire(data: T): void {
    for (const listener of [...this.listeners]) {
      listener(data);
    }
  }

  dispose(): void {
    this.listeners.clear();
  }
}

export class Position {
  constructor(
    readonly line: number,
    readonly character: number,
  ) {}
}

export class Range {
  readonly start: Position;
  readonly end: Position;

  constructor(startLine: number | Position, startCharacter: number | Position, endLine?: number, endCharacter?: number) {
    if (startLine instanceof Position && startCharacter instanceof Position) {
      this.start = startLine;
      this.end = startCharacter;
    } else {
      this.start = new Position(startLine as number, startCharacter as number);
      this.end = new Position(endLine ?? 0, endCharacter ?? 0);
    }
  }
}

export class Uri {
  readonly scheme: string;
  readonly authority: string;
  readonly path: string;
  readonly query: string;
  readonly fragment: string;

  constructor(
    path: string,
    scheme = "file",
    authority = "",
    query = "",
    fragment = "",
  ) {
    this.scheme = scheme;
    this.authority = authority;
    this.path = path;
    this.query = query;
    this.fragment = fragment;
  }

  get fsPath(): string {
    return this.path;
  }

  static file(filePath: string): Uri {
    return new Uri(filePath, "file");
  }

  static from(components: {
    scheme: string;
    authority?: string;
    path?: string;
    query?: string;
    fragment?: string;
  }): Uri {
    return new Uri(
      components.path ?? "",
      components.scheme,
      components.authority ?? "",
      components.query ?? "",
      components.fragment ?? "",
    );
  }

  static parse(value: string): Uri {
    const match = /^([a-zA-Z][a-zA-Z0-9+.-]*):(?:\/\/([^/?#]*))?([^?#]*)(?:\?([^#]*))?(?:#(.*))?$/.exec(value);
    if (!match) return new Uri(value);
    return new Uri(match[3] ?? "", match[1], match[2] ?? "", match[4] ?? "", match[5] ?? "");
  }

  static joinPath(base: Uri, ...parts: string[]): Uri {
    return new Uri([base.path, ...parts].join("/"), base.scheme, base.authority, base.query, base.fragment);
  }

  with(change: {
    scheme?: string;
    authority?: string;
    path?: string;
    query?: string;
    fragment?: string;
  }): Uri {
    return new Uri(
      change.path ?? this.path,
      change.scheme ?? this.scheme,
      change.authority ?? this.authority,
      change.query ?? this.query,
      change.fragment ?? this.fragment,
    );
  }

  toString(): string {
    if (this.scheme === "file" && !this.authority && !this.query && !this.fragment) {
      return this.path;
    }
    const auth = this.authority ? `//${this.authority}` : "";
    const q = this.query ? `?${this.query}` : "";
    const f = this.fragment ? `#${this.fragment}` : "";
    return `${this.scheme}:${auth}${this.path}${q}${f}`;
  }
}

export type RecordedEditOp =
  | { kind: "replace"; uri: Uri; range: Range; newText: string }
  | { kind: "insert"; uri: Uri; position: Position; newText: string }
  | { kind: "createFile"; uri: Uri; options?: { overwrite?: boolean; ignoreIfExists?: boolean } }
  | { kind: "deleteFile"; uri: Uri; options?: { recursive?: boolean; ignoreIfNotExists?: boolean } }
  | { kind: "renameFile"; oldUri: Uri; newUri: Uri; options?: { overwrite?: boolean; ignoreIfExists?: boolean } };

export class WorkspaceEdit {
  readonly operations: RecordedEditOp[] = [];

  replace(uri: Uri, range: Range, newText: string): void {
    this.operations.push({ kind: "replace", uri, range, newText });
  }

  insert(uri: Uri, position: Position, newText: string): void {
    this.operations.push({ kind: "insert", uri, position, newText });
  }

  createFile(uri: Uri, options?: { overwrite?: boolean; ignoreIfExists?: boolean }): void {
    this.operations.push({ kind: "createFile", uri, options });
  }

  deleteFile(uri: Uri, options?: { recursive?: boolean; ignoreIfNotExists?: boolean }): void {
    this.operations.push({ kind: "deleteFile", uri, options });
  }

  renameFile(oldUri: Uri, newUri: Uri, options?: { overwrite?: boolean; ignoreIfExists?: boolean }): void {
    this.operations.push({ kind: "renameFile", oldUri, newUri, options });
  }

  get size(): number {
    return this.operations.length;
  }
}

export class TabInputText {
  constructor(readonly uri: Uri) {}
}

export class TabInputTextDiff {
  constructor(
    readonly original: Uri,
    readonly modified: Uri,
  ) {}
}

export class TabInputTextMultiDiff {
  constructor(readonly textDiffs: TabInputTextDiff[]) {}
}

export interface FakeTab {
  label: string;
  input: unknown;
}

export interface FakeTabGroup {
  tabs: FakeTab[];
  activeTab?: FakeTab;
}

/** The slice of a text editor the context collector reads. */
export interface FakeEditor {
  document: { uri: Uri; getText(range?: unknown): string };
  selection: Range;
  selections: Range[];
}

export interface FakeTextDocument {
  uri: Uri;
  isDirty: boolean;
  getText(): string;
}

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

export const ViewColumn = { Beside: -2 } as const;

const didChangeDocEmitter = new EventEmitter<{ document: FakeTextDocument }>();
const didSaveDocEmitter = new EventEmitter<FakeTextDocument>();
const didCloseDocEmitter = new EventEmitter<FakeTextDocument>();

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
  language: "en",
  configuration: new Map<string, unknown>(),
  views: [] as { id: string; provider: unknown; options: unknown }[],
  commands: new Map<string, (...args: unknown[]) => unknown>(),
  panels: [] as MockPanel[],
  contentProviders: new Map<string, { provideTextDocumentContent(uri: Uri): unknown; onDidChange?: unknown }>(),
  executedCommands: [] as { command: string; args: unknown[] }[],
  contextKeys: new Map<string, unknown>(),
  warnings: [] as { message: string; items: string[] }[],
  appliedEdits: [] as WorkspaceEdit[],
  closedTabs: [] as FakeTab[],
  warningResponder: undefined as ((message: string, items: string[]) => string | undefined | Promise<string | undefined>) | undefined,
  applyEditHandler: undefined as ((edit: WorkspaceEdit) => boolean | Promise<boolean>) | undefined,
  workspaceFolders: undefined as { uri: Uri; name?: string; index?: number }[] | undefined,
  textDocuments: [] as FakeTextDocument[],
  tabGroups: [] as FakeTabGroup[],
  activeEditor: undefined as FakeEditor | undefined,
};

export const env = {
  get language(): string {
    return registered.language;
  },
};

export const workspace = {
  asRelativePath(uri: Uri): string {
    const folder = registered.workspaceFolders?.find((f) => uri.fsPath.startsWith(f.uri.fsPath + "/"));
    return folder ? uri.fsPath.slice(folder.uri.fsPath.length + 1) : uri.fsPath;
  },
  get workspaceFolders(): { uri: Uri; name?: string; index?: number }[] | undefined {
    return registered.workspaceFolders;
  },
  get textDocuments() {
    return registered.textDocuments;
  },
  getConfiguration(section?: string) {
    return {
      get<T>(key: string): T | undefined {
        const fullKey = section ? `${section}.${key}` : key;
        return registered.configuration.get(fullKey) as T | undefined;
      },
    };
  },
  registerTextDocumentContentProvider(
    scheme: string,
    provider: { provideTextDocumentContent(uri: Uri): unknown; onDidChange?: unknown },
  ): Disposable {
    registered.contentProviders.set(scheme, provider);
    return {
      dispose: () => {
        if (registered.contentProviders.get(scheme) === provider) {
          registered.contentProviders.delete(scheme);
        }
      },
    };
  },
  async applyEdit(edit: WorkspaceEdit): Promise<boolean> {
    registered.appliedEdits.push(edit);
    if (registered.applyEditHandler) {
      return await registered.applyEditHandler(edit);
    }
    return true;
  },
  onDidChangeTextDocument: didChangeDocEmitter.event,
  onDidSaveTextDocument: didSaveDocEmitter.event,
  onDidCloseTextDocument: didCloseDocEmitter.event,
};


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

export const languages = {
  getDiagnostics(): readonly unknown[] {
    return [];
  },
};

export const window = {
  get activeTextEditor(): FakeEditor | undefined {
    return registered.activeEditor;
  },
  get visibleTextEditors(): readonly FakeEditor[] {
    return registered.activeEditor ? [registered.activeEditor] : [];
  },
  registerWebviewViewProvider(id: string, provider: unknown, options: unknown): Disposable {
    registered.views.push({ id, provider, options });
    return { dispose() {} };
  },
  createWebviewPanel(viewType: string, title: string, column: unknown, options: unknown) {
    const disposeListeners = new Set<() => unknown>();
    const panel = {
      viewType,
      title,
      column,
      options,
      webview: new FakeWebview(),
      onDidDispose(listener: () => unknown): { dispose(): void } {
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
  async showWarningMessage(message: string, ...items: string[]): Promise<string | undefined> {
    registered.warnings.push({ message, items });
    if (registered.warningResponder) {
      return await registered.warningResponder(message, items);
    }
    return undefined;
  },
  tabGroups: {
    get all(): readonly FakeTabGroup[] {
      return registered.tabGroups;
    },
    get activeTabGroup(): FakeTabGroup | undefined {
      return registered.tabGroups[0];
    },
    async close(tabs: FakeTab | readonly FakeTab[]): Promise<boolean> {
      const list = Array.isArray(tabs) ? tabs : [tabs as FakeTab];
      for (const tab of list) {
        registered.closedTabs.push(tab);
        for (const group of registered.tabGroups) {
          const idx = group.tabs.indexOf(tab);
          if (idx >= 0) group.tabs.splice(idx, 1);
          if (group.activeTab === tab) group.activeTab = group.tabs[0];
        }
      }
      return true;
    },
  },
};

export const commands = {
  registerCommand(id: string, callback: (...args: unknown[]) => unknown): Disposable {
    registered.commands.set(id, callback);
    return {
      dispose: () => {
        if (registered.commands.get(id) === callback) {
          registered.commands.delete(id);
        }
      },
    };
  },
  async executeCommand<T = unknown>(command: string, ...args: unknown[]): Promise<T> {
    registered.executedCommands.push({ command, args });
    if (command === "setContext" && typeof args[0] === "string") {
      registered.contextKeys.set(args[0], args[1]);
      return undefined as T;
    }
    if (command === "vscode.diff" && args[0] instanceof Uri && args[1] instanceof Uri) {
      const tab: FakeTab = {
        label: typeof args[2] === "string" ? args[2] : args[1].path,
        input: new TabInputTextDiff(args[0], args[1]),
      };
      if (registered.tabGroups.length === 0) registered.tabGroups.push({ tabs: [] });
      registered.tabGroups[0].tabs.push(tab);
      registered.tabGroups[0].activeTab = tab;
      return undefined as T;
    }
    if (command === "vscode.changes" && typeof args[0] === "string" && Array.isArray(args[1])) {
      const diffs = (args[1] as [Uri, Uri | undefined, Uri | undefined][])
        .filter((entry) => entry[1] instanceof Uri && entry[2] instanceof Uri)
        .map((entry) => new TabInputTextDiff(entry[1]!, entry[2]!));
      const tab: FakeTab = { label: args[0], input: new TabInputTextMultiDiff(diffs) };
      if (registered.tabGroups.length === 0) registered.tabGroups.push({ tabs: [] });
      registered.tabGroups[0].tabs.push(tab);
      registered.tabGroups[0].activeTab = tab;
      return undefined as T;
    }
    const handler = registered.commands.get(command);
    if (handler) {
      return (await handler(...args)) as T;
    }
    return undefined as T;
  },
};

export function fireDidChangeTextDocument(document: FakeTextDocument): void {
  didChangeDocEmitter.fire({ document });
}

export function fireDidSaveTextDocument(document: FakeTextDocument): void {
  didSaveDocEmitter.fire(document);
}

export function fireDidCloseTextDocument(document: FakeTextDocument): void {
  didCloseDocEmitter.fire(document);
}

export function reset(): void {
  registered.views.length = 0;
  registered.commands.clear();
  registered.panels.length = 0;
  registered.contentProviders.clear();
  registered.executedCommands.length = 0;
  registered.contextKeys.clear();
  registered.warnings.length = 0;
  registered.appliedEdits.length = 0;
  registered.closedTabs.length = 0;
  registered.warningResponder = undefined;
  registered.applyEditHandler = undefined;
  registered.workspaceFolders = undefined;
  registered.language = "en";
  registered.configuration.clear();
  registered.textDocuments.length = 0;
  registered.activeEditor = undefined;
  registered.tabGroups.length = 0;
  didChangeDocEmitter.dispose();
  didSaveDocEmitter.dispose();
  didCloseDocEmitter.dispose();
}

export const ExtensionMode = { Production: 1, Development: 2, Test: 3 } as const;
