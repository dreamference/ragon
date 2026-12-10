import * as fs from "node:fs";
import { socketExists } from "../test/support/socket-exists";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { FrameDecoder, encodeFrame, listenPathFor, startContextSocket } from "./ipc";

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
        document: { uri: doc, getText: () => "selected text" },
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
      workspaceFolders: [{ uri: { fsPath: "/w" } }],
    },
  };
}

function tuiAsk(file: string, workspaceRoot: string) {
  return new Promise<any>((resolve, reject) => {
    const client = net.createConnection(listenPathFor(file));
    const decoder = new FrameDecoder();
    const timer = setTimeout(() => { client.destroy(); reject(new Error("no answer in 5 s")); }, 5000);
    client.on("data", (c) => {
      const [first] = decoder.push(c);
      if (first) { clearTimeout(timer); client.end(); resolve(first); }
    });
    client.on("error", reject);
    client.write(encodeFrame({
      type: "request", requestId: "tui-1", sourceClientId: "codex-tui", version: 0,
      method: "ide-context", params: { workspaceRoot },
    }));
  });
}

const pipeOrFileExists = socketExists;

describe("the TUI's /ide link against a running extension (IE-8)", () => {
  const dirs: string[] = [];
  afterEach(() => { for (const d of dirs.splice(0)) fs.rmSync(d, { recursive: true, force: true }); });

  it("delivers the open file, the selection and the open tabs", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-link-"));
    dirs.push(dir);
    const file = path.join(dir, "ipc", "ipc.sock");
    const subscriptions: { dispose(): unknown }[] = [];
    startContextSocket({ subscriptions }, editor(), { socketPath: file });
    for (let i = 0; i < 100 && !pipeOrFileExists(file); i++) await new Promise((r) => setTimeout(r, 20));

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
    subscriptions[0].dispose();
  });
});
