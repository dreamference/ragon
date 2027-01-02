import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { DARWIN_SUN_PATH_MAX, FrameDecoder, WINDOWS_PIPE_PATH, defaultSocketPath, encodeFrame, isPipePath, startContextSocket } from "./ipc";

/**
 * IE-8: the terminal's `/ide` link. The client side below sends the exact frame the TUI sends
 * (u32 LE length + JSON, sourceClientId "codex-tui", version 0, method "ide-context", params.workspaceRoot)
 * to a socket started by the extension's own entry point over a stand-in editor, and checks that the
 * open file and the selection arrive in the shape the TUI's context model reads.
 */
const pos = (line: number, character: number) => ({ line, character });
const uri = (fsPath: string) => ({ fsPath, toString: () => `file://${fsPath}` });

function editor() {
  const doc = uri("/w/src/main.ts");
  const range = { start: pos(2, 4), end: pos(3, 9) };
  return {
    window: {
      activeTextEditor: {
        document: { uri: doc, offsetAt: (p: { line: number; character: number }) => p.line * 20 + p.character, getText: () => "selected text" },
        selection: range,
        selections: [range],
      },
      tabGroups: {
        all: [{ tabs: [
          { label: "main.ts", input: { uri: doc } },
          { label: "lib.ts", input: { uri: uri("/w/src/lib.ts") } },
          { label: "Settings", input: {} },
        ] }],
      },
    },
    languages: { getDiagnostics: () => [] },
    workspace: {
      asRelativePath: (u: { fsPath: string }) => u.fsPath.replace(/^\/w\//, ""),
      workspaceFolders: [{ uri: uri("/w") }],
      getWorkspaceFolder: () => ({ uri: uri("/w") }),
    },
  };
}

function tuiAsk(file: string, workspaceRoot: string) {
  return new Promise<any>((resolve, reject) => {
    const client = net.createConnection(file);
    const decoder = new FrameDecoder();
    const timer = setTimeout(() => { client.destroy(); reject(new Error("no answer in 5 s")); }, 5000);
    client.on("data", (c) => {
      const [first] = decoder.push(c);
      if (first) { clearTimeout(timer); client.end(); resolve(first); }
    });
    client.on("error", (error) => { clearTimeout(timer); reject(error); });
    client.write(encodeFrame({
      type: "request", requestId: "tui-1", sourceClientId: "codex-tui", version: 0,
      method: "ide-context", params: { workspaceRoot },
    }));
  });
}

/** Connection-ready signal: resolves once the endpoint accepts a connection, whatever its kind (unix socket or pipe). */
async function waitReady(endpoint: string): Promise<void> {
  for (let i = 0; i < 150; i++) {
    const ok = await new Promise<boolean>((resolve) => {
      const probe = net.createConnection(endpoint);
      probe.once("connect", () => { probe.destroy(); resolve(true); });
      probe.once("error", () => resolve(false));
    });
    if (ok) return;
    await new Promise((r) => setTimeout(r, 20));
  }
  throw new Error(`${endpoint} never accepted a connection`);
}

describe("the TUI's /ide link against a running extension (IE-8)", () => {
  const dirs: string[] = [];
  const subscriptions: { dispose(): unknown }[] = [];
  // Guaranteed teardown: the listener goes first, then the directory, even when an assertion failed.
  afterEach(() => {
    vi.unstubAllEnvs();
    for (const s of subscriptions.splice(0)) s.dispose();
    for (const d of dirs.splice(0)) fs.rmSync(d, { recursive: true, force: true });
  });

  /** Unix socket under a private temp directory on Linux and macOS; the specified named pipe on Windows. */
  function endpoint(): string {
    if (process.platform === "win32") return `\\\\.\\pipe\\ragon-ide-link-${process.pid}-${Date.now()}`;
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-link-"));
    dirs.push(dir);
    return path.join(dir, "ipc", "ipc.sock");
  }

  it("delivers the open file, the selection and the open tabs", async () => {
    const file = endpoint();
    startContextSocket({ subscriptions }, editor(), { socketPath: file });
    await waitReady(file);

    const reply = await tuiAsk(file, "/w");
    expect(reply).toMatchObject({ type: "response", requestId: "tui-1", resultType: "success" });
    const ctx = reply.result.ideContext;
    expect(ctx.activeFile).toMatchObject({
      label: "main.ts",
      path: "src/main.ts",
      activeSelectionContent: "selected text",
      selection: { start: { line: 2, character: 4 }, end: { line: 3, character: 9 } },
    });
    expect(ctx.openTabs).toEqual([
      { label: "main.ts", path: "src/main.ts" },
      { label: "lib.ts", path: "src/lib.ts" },
    ]);

    // The window does not answer for a folder it has not open.
    expect((await tuiAsk(file, "/other")).error).toBe("no-handler-for-request");
  });

  it("two_windows_keep_context_for_each_root (#5898)", async () => {
    const file = endpoint();
    const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-roots-"));
    dirs.push(scratch);
    const open = (name: string) => {
      const root = path.join(scratch, name);
      fs.mkdirSync(root);
      const canonical = fs.realpathSync.native(root);
      const digest = createHash("sha256")
        .update(process.platform === "win32" ? canonical.toLowerCase() : canonical)
        .digest("hex").slice(0, 16);
      const scoped = isPipePath(file) ? `${file}-${digest}` : `${file.slice(0, -5)}-${digest}.sock`;
      const api = editor();
      api.workspace.workspaceFolders = [{ uri: uri(root) }];
      api.workspace.getWorkspaceFolder = () => ({ uri: uri(root) });
      api.workspace.asRelativePath = (u) => path.relative(root, u.fsPath);
      api.window.activeTextEditor.document.uri = uri(path.join(root, `${name}.ts`));
      api.window.tabGroups.all[0].tabs = [{ label: `${name}.ts`, input: { uri: api.window.activeTextEditor.document.uri } }];
      const owner: typeof subscriptions = [];
      startContextSocket({ subscriptions: owner }, api, { socketPath: file });
      subscriptions.push(...owner);
      return { root, scoped, close: () => owner.forEach((s) => s.dispose()) };
    };

    const first = open("first");
    await waitReady(file);
    const second = open("second");
    // Requests to the existing endpoint demonstrate the original singleton failure.
    expect((await tuiAsk(file, first.root)).resultType).toBe("success");
    expect((await tuiAsk(file, second.root)).error).toBe("no-handler-for-request");

    await waitReady(second.scoped);
    for (const [window, label] of [[first, "first.ts"], [second, "second.ts"]] as const) {
      expect(await tuiAsk(window.scoped, window.root)).toMatchObject({
        resultType: "success",
        result: { ideContext: { openTabs: [{ label, path: label }] } },
      });
    }
    expect((await tuiAsk(second.scoped, first.root)).error).toBe("no-handler-for-request");
    first.close();
    expect((await tuiAsk(second.scoped, second.root)).resultType).toBe("success");
  });

  /** An editor window over `roots`, with one open file per root. Returns what closes the window. */
  function openWindow(roots: string[], socketPath?: string): () => void {
    const api = editor();
    const owns = (u: { fsPath: string }) => roots.find((root) => u.fsPath.startsWith(root + path.sep)) ?? roots[0];
    const tabs = roots.map((root) => {
      const label = `${path.basename(root)}.ts`;
      return { label, input: { uri: uri(path.join(root, label)) } };
    });
    api.workspace.workspaceFolders = roots.map((root) => ({ uri: uri(root) }));
    api.workspace.getWorkspaceFolder = ((u: { fsPath: string }) => ({ uri: uri(owns(u)) })) as never;
    api.workspace.asRelativePath = (u) => path.relative(owns(u), u.fsPath);
    api.window.activeTextEditor.document.uri = tabs[0].input.uri;
    api.window.tabGroups.all[0].tabs = tabs;
    const owner: typeof subscriptions = [];
    startContextSocket({ subscriptions: owner }, api, { socketPath });
    subscriptions.push(...owner);
    return () => owner.forEach((s) => s.dispose());
  }

  const workspaceSuffix = (root: string) => {
    const canonical = fs.realpathSync.native(root);
    return "-" + createHash("sha256")
      .update(process.platform === "win32" ? canonical.toLowerCase() : canonical)
      .digest("hex").slice(0, 16);
  };

  it.fails("the_remaining_window_takes_over_a_shared_root (#5898)", async () => {
    const file = endpoint();
    const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-shared-"));
    dirs.push(scratch);
    const [shared, one, two] = ["shared", "one", "two"].map((name) => {
      const root = path.join(scratch, name);
      fs.mkdirSync(root);
      return root;
    });
    const scoped = (root: string) =>
      isPipePath(file) ? file + workspaceSuffix(root) : `${file.slice(0, -5)}${workspaceSuffix(root)}.sock`;

    const closeFirst = openWindow([shared, one], file);
    await waitReady(file);
    await waitReady(scoped(shared));
    const closeSecond = openWindow([shared, two], file);
    await waitReady(scoped(two));
    expect((await tuiAsk(file, two)).error).toBe("no-handler-for-request");
    closeFirst();

    // Both the shared folder's endpoint and the one older terminals use pass to the second window.
    for (const endpoint of [scoped(shared), file]) {
      await waitReady(endpoint);
      expect((await tuiAsk(endpoint, shared)).resultType).toBe("success");
    }
    expect((await tuiAsk(file, two)).resultType).toBe("success");

    // A window closed while it waits for an endpoint never takes it.
    const closeThird = openWindow([shared], file);
    await new Promise((r) => setTimeout(r, 200));
    closeThird();
    closeSecond();
    await new Promise((r) => setTimeout(r, 1500));
    for (const endpoint of [scoped(shared), scoped(two), file]) {
      await expect(tuiAsk(endpoint, shared)).rejects.toBeDefined();
    }
  });

  it.fails("the workspace endpoint of a long home is the same whatever the temp directory (#5898)", () => {
    // 91 bytes for the unscoped socket: it fits on Linux, and the workspace's longer name does not.
    const home = `/${"h".repeat(91 - 1 - "/ipc/ipc.sock".length)}`;
    const uid = process.getuid?.() ?? 0;
    expect(defaultSocketPath(home, "linux", "/a")).toBe(`${home}/ipc/ipc.sock`);
    for (const tmp of ["/a", "/b"]) {
      expect(defaultSocketPath(home, "linux", tmp, "-0123456789abcdef")).toBe(`/tmp/codex-ipc-${uid}/ipc-0123456789abcdef.sock`);
    }
    expect(defaultSocketPath("/home/u", "linux", "/a", "-0123456789abcdef")).toBe("/home/u/ipc/ipc-0123456789abcdef.sock");
  });

  // runs/5898.sh builds the terminal's own client (codex-patches/0104) and names it here.
  const terminal = process.env.RAGON_IDE_CONTEXT_CLIENT;
  it.skipIf(!terminal)("the terminal's client reaches each window, in a short and a long home (#5898)", async () => {
    const ask = (home: string, root: string, tmp: string) =>
      new Promise<string>((resolve, reject) => {
        const child = spawn(terminal!, [root, home], { env: { ...process.env, TMPDIR: tmp } });
        let out = "";
        child.stdout.on("data", (b) => { out += b; });
        child.stderr.on("data", (b) => { out += b; });
        child.on("error", reject);
        child.on("close", (code) => resolve(`${code} ${out}`));
      });
    const scratch = fs.mkdtempSync(path.join(fs.realpathSync.native("/tmp"), "ragon-"));
    dirs.push(scratch);
    const [first, second, editorTmp, terminalTmp] = ["first", "second", "a", "b"].map((name) => {
      const dir = path.join(scratch, name);
      fs.mkdirSync(dir);
      return dir;
    });
    // 95 bytes for the unscoped socket fit everywhere; 112 for a workspace's socket fit nowhere.
    const long = path.join(scratch, "h".repeat(95 - "//ipc/ipc.sock".length - scratch.length));
    vi.stubEnv("TMPDIR", editorTmp);
    for (const home of [path.join(scratch, "home"), long]) {
      fs.mkdirSync(home);
      vi.stubEnv("CODEX_HOME", home);
      const closeFirst = openWindow([first]);
      await waitReady(path.join(home, "ipc", "ipc.sock"));
      const closeSecond = openWindow([second]);
      const scoped = defaultSocketPath(home, undefined, undefined, workspaceSuffix(second));
      expect(path.dirname(scoped) === path.join(home, "ipc")).toBe(home !== long);
      await waitReady(scoped);
      for (const [root, tab] of [[first, "first.ts"], [second, "second.ts"]]) {
        const answer = await ask(home, root, terminalTmp);
        expect(answer).toMatch(/^0 /);
        expect(answer).toContain(tab);
      }
      closeFirst();
      closeSecond();
    }
  });

  it("stops answering once the extension context disposes the listener", async () => {
    const file = endpoint();
    startContextSocket({ subscriptions }, editor(), { socketPath: file });
    await waitReady(file);
    subscriptions[0].dispose();
    await expect(tuiAsk(file, "/w")).rejects.toBeDefined();
  });

  it("serves context when the editor opens an unresolved symlink root and the TUI asks by realpath", async () => {
    const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-sym-"));
    dirs.push(scratch);
    const realWs = path.join(scratch, "WorkspaceDir");
    const linkWs = path.join(scratch, "ws-link");
    fs.mkdirSync(path.join(realWs, "src"), { recursive: true });
    fs.writeFileSync(path.join(realWs, "src", "main.ts"), "line0\nline1\n    selected text\n");
    fs.symlinkSync(realWs, linkWs, "junction");

    const folderUri = uri(linkWs);
    const doc = uri(path.join(linkWs, "src", "main.ts"));
    const range = { start: pos(2, 4), end: pos(2, 17) };
    const symEditor = {
      window: {
        activeTextEditor: {
          document: { uri: doc, offsetAt: (p: { line: number; character: number }) => p.line * 20 + p.character, getText: () => "selected text" },
          selection: range,
          selections: [range],
        },
        tabGroups: { all: [{ tabs: [{ label: "main.ts", input: { uri: doc } }] }] },
      },
      languages: { getDiagnostics: () => [] },
      workspace: {
        asRelativePath: () => "src/main.ts",
        workspaceFolders: [{ uri: folderUri }],
        getWorkspaceFolder: () => ({ uri: folderUri }),
      },
    };

    const file = endpoint();
    startContextSocket({ subscriptions }, symEditor, { socketPath: file });
    await waitReady(file);

    const tuiRoot = (fs.realpathSync.native ?? fs.realpathSync)(linkWs);
    const reply = await tuiAsk(file, tuiRoot);
    expect(reply).toMatchObject({ type: "response", requestId: "tui-1", resultType: "success" });
    expect(reply.result.ideContext.activeFile.path).toBe("src/main.ts");
    expect(Buffer.byteLength(defaultSocketPath(path.join(scratch, "long-home-" + "x".repeat(40)), "darwin"))).toBeLessThanOrEqual(DARWIN_SUN_PATH_MAX);
  });
});

describe("the Windows endpoint of the link (IE-8)", () => {
  it("is the terminal's named pipe on win32 and the codex-home socket elsewhere", () => {
    expect(WINDOWS_PIPE_PATH).toBe("\\\\.\\pipe\\codex-ipc");
    expect(defaultSocketPath("/h", "win32")).toBe(WINDOWS_PIPE_PATH);
    expect(isPipePath(defaultSocketPath("/h", "win32"))).toBe(true);
    expect(isPipePath(defaultSocketPath("/h", "linux"))).toBe(false);
    expect(defaultSocketPath("/h", "darwin")).toBe(path.join("/h", "ipc", "ipc.sock"));
  });

  it("treats only a pipe-namespace path as a pipe", () => {
    expect(isPipePath("\\\\.\\pipe\\x")).toBe(true);
    expect(isPipePath("\\\\?\\pipe\\x")).toBe(true);
    expect(isPipePath("\\\\host\\share\\pipe\\x")).toBe(false);
    expect(isPipePath("/tmp/pipe/x")).toBe(false);
    expect(isPipePath("pipe\\x")).toBe(false);
  });
});
