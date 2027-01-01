/** A recording stand-in for the editor API: the tests never touch a real editor. */

import type { EditorApi } from "../../src/context";
import { existsSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";

export interface MockPanel {
  viewType: string;
  title: string;
  column: unknown;
  options: unknown;
  webview: FakeWebview;
  onDidDispose(listener: () => unknown): { dispose(): void };
  dispose(): void;
}

/** The newest tab of a group is its active one; `vscode.diff` and `vscode.changes` open one in the active group, as in the editor. */
export interface MockTab {
  /** The editor group, 0 when none is named. */
  group?: number;
  isDirty: boolean;
  input: { uri?: Uri; original?: Uri; modified?: Uri; textDiffs?: { original: Uri; modified: Uri }[] };
}

interface ContentProvider {
  provideTextDocumentContent(uri: Uri): string;
  onDidChange?: (listener: (uri: Uri) => unknown) => { dispose(): void };
}

export const registered = {
  messages: [] as { message: string; actions: string[] }[],
  clipboard: [] as string[],
  views: [] as { id: string; provider: unknown; options: unknown }[],
  commands: new Map<string, (...args: unknown[]) => unknown>(),
  tabs: [] as MockTab[],
  activeGroup: 0,
  tabsChanged: undefined as unknown as EventEmitter<void>,
  saved: undefined as unknown as EventEmitter<TextEditor["document"]>,
  executions: [] as { id: string; args: unknown[] }[],
  externalUrls: [] as string[],
  providers: new Map<string, ContentProvider>(),
  editors: [] as TextEditor[],
  contextEditor: undefined as EditorApi["window"]["activeTextEditor"],
  backgroundEditors: [] as TextEditor[],
  edits: [] as WorkspaceEdit[],
  warnings: [] as string[],
  quickPick: 0,
  confirm: true,
  beforeConfirm: undefined as (() => Promise<void>) | undefined,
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
  constructor(readonly path: string, readonly scheme = "file", readonly query = "") {}
  static file(file: string): Uri { return new Uri(file); }
  static parse(value: string): Uri {
    const [, scheme, path, query] = /^([a-z][a-z0-9+.-]*):([^?]*)\??(.*)$/i.exec(value)!;
    return new Uri(path, scheme, query);
  }
  static from(value: { path: string; scheme: string; query?: string }): Uri {
    return new Uri(value.path, value.scheme, value.query);
  }
  get fsPath(): string {
    return this.path;
  }
  static joinPath(base: Uri, ...parts: string[]): Uri {
    return new Uri([base.path, ...parts].join("/"));
  }
  /** As in VS Code, `C:` and `c:` name the same drive. */
  toString(): string {
    return this.scheme === "file" ? this.path.replace(/^[A-Z](?=:\\)/, (drive) => drive.toLowerCase()) : `${this.scheme}:${this.path}?${this.query}`;
  }
}

export class EventEmitter<T> {
  private readonly listeners = new Set<(value: T) => unknown>();
  readonly event = (listener: (value: T) => unknown) => {
    this.listeners.add(listener);
    return { dispose: () => { this.listeners.delete(listener); } };
  };
  fire(value: T): void { for (const listener of this.listeners) listener(value); }
  dispose(): void { this.listeners.clear(); }
}

export class Range {
  constructor(readonly startLine: number, readonly startCharacter: number,
    readonly endLine: number, readonly endCharacter: number) {}
}
export const EndOfLine = { LF: 1, CRLF: 2 } as const;

export class TextEditor {
  readonly document: { uri: Uri; isDirty: boolean; isClosed: boolean; version: number;
    eol: number; getText(): string };
  beforeApply?: () => void;

  constructor(uri: Uri, private text: string) {
    this.document = {
      uri, isDirty: false, isClosed: false, version: 1,
      eol: text.includes("\r\n") ? EndOfLine.CRLF : EndOfLine.LF,
      getText: () => this.text,
    };
  }

  type(text: string): void {
    this.text = text;
    this.document.isDirty = true;
    this.document.version += 1;
  }

  save(): void {
    writeFileSync(this.document.uri.fsPath, this.text);
    this.document.isDirty = false;
    registered.saved.fire(this.document);
  }

  async edit(build: (edit: {
    replace(range: Range, text: string): void;
    setEndOfLine(eol: number): void;
  }) => void): Promise<boolean> {
    const version = this.document.version;
    let replacement: string | undefined;
    let eol = this.document.eol;
    build({
      replace: (_range, text) => { replacement = text; },
      setEndOfLine: (value) => { eol = value; },
    });
    this.beforeApply?.();
    if (version !== this.document.version || replacement === undefined) return false;
    this.document.eol = eol;
    this.type(replacement.replace(/\r?\n/g, eol === EndOfLine.CRLF ? "\r\n" : "\n"));
    return true;
  }
}

export class WorkspaceEdit {
  readonly operations: unknown[][] = [];
  createFile(uri: Uri, options: unknown): void { this.operations.push(["create", uri, options]); }
  deleteFile(uri: Uri, options: unknown): void { this.operations.push(["delete", uri, options]); }
  renameFile(from: Uri, to: Uri, options: unknown): void { this.operations.push(["rename", from, to, options]); }
  replace(uri: Uri, range: Range, text: string): void { this.operations.push(["replace", uri, range, text]); }
}

export const ViewColumn = { Beside: -2 } as const;

export const env = {
  get language(): string {
    return registered.language;
  },
  clipboard: {
    writeText: async (text: string) => void registered.clipboard.push(text),
  },
  openExternal: async (uri: Uri) => {
    registered.externalUrls.push(`${uri.scheme}:${uri.path}${uri.query ? `?${uri.query}` : ""}`);
    return true;
  },
};

registered.saved = new EventEmitter();
registered.tabsChanged = new EventEmitter();

export const workspace = {
  onDidSaveTextDocument: (listener: (document: TextEditor["document"]) => unknown) => registered.saved.event(listener),
  get textDocuments() {
    return [...registered.editors, ...registered.backgroundEditors].map(({ document }) => document);
  },
  async openTextDocument(uri: Uri): Promise<TextEditor["document"]> {
    const existing = this.textDocuments.find((document) => document.uri.toString() === uri.toString());
    if (existing) return existing;
    const editor = new TextEditor(uri, readFileSync(uri.fsPath, "utf8"));
    registered.backgroundEditors.push(editor);
    return editor.document;
  },
  registerTextDocumentContentProvider(scheme: string, provider: ContentProvider) {
    registered.providers.set(scheme, provider);
    return { dispose: () => { registered.providers.delete(scheme); } };
  },
  async applyEdit(edit: WorkspaceEdit): Promise<boolean> {
    registered.edits.push(edit);
    // Like the editor's own file edits: on disk at once, and never over a file that is there.
    for (const [kind, uri, ...rest] of edit.operations as [string, Uri, ...unknown[]][]) {
      if (kind === "create") {
        if (existsSync(uri.fsPath)) return false;
        writeFileSync(uri.fsPath, (rest[0] as { contents: Uint8Array }).contents);
      } else if (kind === "delete") {
        if (!existsSync(uri.fsPath)) return false;
        rmSync(uri.fsPath);
      } else if (kind === "rename") {
        const to = rest[0] as Uri;
        if (existsSync(to.fsPath)) return false;
        renameSync(uri.fsPath, to.fsPath);
        for (const list of [registered.editors, registered.backgroundEditors]) {
          for (const [index, { document }] of list.entries()) {
            if (document.uri.fsPath === uri.fsPath) list[index] = new TextEditor(to, document.getText());
          }
        }
      } else return false;
    }
    return true;
  },
  get workspaceFolders(): { uri: Uri; name?: string; index?: number }[] | undefined {
    return registered.workspaceFolders;
  },
  /** Tests open a folder by assigning here; `reset` clears it. */
  set workspaceFolders(value: { uri: { fsPath: string } }[] | undefined) {
    registered.workspaceFolders = value as never;
  },
  getWorkspaceFolder: (uri: { fsPath: string }) => registered.workspaceFolders?.find(({ uri: folder }) => uri.fsPath.startsWith(folder.fsPath)),
  asRelativePath: (uri: { fsPath: string }) => uri.fsPath,
  getConfiguration(section?: string) {
    return {
      get<T>(key: string): T | undefined {
        const fullKey = section ? `${section}.${key}` : key;
        return registered.configuration.get(fullKey) as T | undefined;
      },
    };
  },
};

export const languages = { getDiagnostics: () => [] };

export const window = {
  get activeTextEditor() { return registered.contextEditor; },
  tabGroups: {
    onDidChangeTabs: (listener: () => unknown) => registered.tabsChanged.event(listener),
    onDidChangeTabGroups: () => ({ dispose() {} }),
    get all() {
      const groups = new Set([registered.activeGroup, ...registered.tabs.map((tab) => tab.group ?? 0)]);
      return [...groups].sort((a, b) => a - b).map((group) => {
        const tabs = registered.tabs.filter((tab) => (tab.group ?? 0) === group);
        return { tabs, activeTab: tabs.at(-1), isActive: group === registered.activeGroup };
      });
    },
    get activeTabGroup() { return this.all.find((group) => group.isActive)!; },
    async close(tabs: MockTab[]): Promise<boolean> {
      registered.tabs = registered.tabs.filter((tab) => !tabs.includes(tab));
      registered.tabsChanged.fire();
      return true;
    },
  },
  get visibleTextEditors() { return registered.editors; },
  async showTextDocument(document: TextEditor["document"]): Promise<TextEditor> {
    const existing = registered.editors.find((editor) => editor.document === document);
    if (existing) return existing;
    const index = registered.backgroundEditors.findIndex((editor) => editor.document === document);
    if (index < 0) throw new Error("Document is not open");
    const [editor] = registered.backgroundEditors.splice(index, 1);
    registered.editors.push(editor);
    return editor;
  },
  async showQuickPick<T>(items: readonly T[]): Promise<T | undefined> { return items[registered.quickPick]; },
  async showWarningMessage(message: string, ...rest: unknown[]): Promise<string | undefined> {
    const choice = rest.find((item) => typeof item === "string");
    registered.warnings.push(message);
    if (choice) await registered.beforeConfirm?.();
    return registered.confirm ? choice : undefined;
  },
  showInformationMessage(message: string, ...actions: string[]): Promise<string | undefined> {
    if (!actions.length) registered.warnings.push(message);
    registered.messages.push({ message, actions });
    return Promise.resolve(actions[0]);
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
  async executeCommand(id: string, ...args: unknown[]): Promise<unknown> {
    registered.executions.push({ id, args });
    if (id === "vscode.diff") {
      registered.tabs.push({ isDirty: false, group: registered.activeGroup, input: { original: args[0] as Uri, modified: args[1] as Uri } });
      registered.tabsChanged.fire();
    } else if (id === "vscode.changes") {
      const textDiffs = (args[1] as [Uri, Uri, Uri][]).map(([, original, modified]) => ({ original, modified }));
      registered.tabs.push({ isDirty: false, group: registered.activeGroup, input: { textDiffs } });
      registered.tabsChanged.fire();
    }
    return registered.commands.get(id)?.(...args);
  },
  registerCommand(id: string, callback: (...args: unknown[]) => unknown) {
    registered.commands.set(id, callback);
    return { dispose: () => { registered.commands.delete(id); } };
  },
};

export function reset(): void {
  registered.views.length = 0;
  registered.messages.length = 0;
  registered.clipboard.length = 0;
  registered.commands.clear();
  registered.executions.length = 0;
  registered.externalUrls.length = 0;
  registered.tabs = [];
  registered.activeGroup = 0;
  registered.saved.dispose();
  registered.tabsChanged.dispose();
  registered.providers.clear();
  registered.editors.length = 0;
  registered.contextEditor = undefined;
  registered.backgroundEditors.length = 0;
  registered.edits.length = 0;
  registered.warnings.length = 0;
  registered.quickPick = 0;
  registered.confirm = true;
  registered.beforeConfirm = undefined;
  registered.panels.length = 0;
  registered.language = "en";
  registered.configuration.clear();
  registered.workspaceFolders = undefined;
}
