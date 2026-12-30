// The agent message board (DESKTOP_PARITY Phase 3 item 10): read from the extension's own SQLite file, read only.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { describe, expect, it } from "vitest";

import { boardFile, postText, readBoards } from "./board";
import { requireReal } from "./real-ragon";

/** The extension's own DDL (fixtures/agent-message-board-schema.sql: `SCHEMA` of local.rs, checked below). */
const SCHEMA = fs.readFileSync(path.join(__dirname, "fixtures", "agent-message-board-schema.sql"), "utf8");

const fixture = path.resolve(__dirname, "../../../ragon-rs/vectors/desktop/agent_message_board_1.sqlite");

describe("the agent message board", () => {
  it("finds the file where the server keeps it", () => {
    const home = path.resolve("/home/u/.ragon");
    const configured = path.resolve("/data/sqlite");
    expect(boardFile(home, null, {})).toBe(path.join(home, "agent_message_board_1.sqlite"));
    expect(boardFile(home, configured, {})).toBe(path.join(configured, "agent_message_board_1.sqlite"));
    expect(boardFile(home, configured, { CODEX_SQLITE_HOME: "/env/sqlite" })).toBe(path.join(path.resolve("/env/sqlite"), "agent_message_board_1.sqlite"));
  });

  it("reads a Ragon board newest first, preserves its data and hides it after deletion", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "board-"));
    const file = boardFile(dir, null, {});
    try {
      fs.copyFileSync(fixture, file);
      const before = fs.readFileSync(file);
      const boards = readBoards(file);
      expect(boards).toHaveLength(1);
      const [board] = boards;
      expect(board.channels).toEqual([{ name: "fixture", author: "/root", posts: 2 }]);
      expect(board.posts.map(({ author, channel, text }) => [author, channel, text])).toEqual([
        ["/root", "fixture", "Fixture reply."],
        ["/root", "fixture", "Fixture thread."],
      ]);
      const [reply, thread] = board.posts;
      expect(thread.root).toBe(thread.id);
      expect(reply.root).toBe(thread.id);
      expect(reply.id).not.toBe(thread.id);
      expect(fs.readFileSync(file)).toEqual(before);

      const db = new DatabaseSync(file);
      try {
        const stored = db.prepare("SELECT timestamp FROM posts WHERE id = ?").get(reply.id) as { timestamp: number };
        expect(reply.at).toBe(Math.floor(stored.timestamp / 1000));
        db.prepare("INSERT INTO deleted_boards (board) VALUES (?)").run(board.board);
      } finally {
        db.close();
      }
      expect(readBoards(file)).toEqual([]);
      expect(readBoards(path.join(dir, "none.sqlite"))).toEqual([]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("reads a post's text from its payload", () => {
    expect(postText('{"metadata":{},"text":"hi"}')).toBe("hi");
    expect(postText("not json")).toBe("");
  });
});

function expectSchema(source: string, fixture: string): void {
  const found = /const SCHEMA: &str = "\n([\s\S]*?)";/.exec(source);
  expect(found, "SCHEMA constant not found in local.rs").not.toBeNull();
  expect((found as RegExpExecArray)[1]).toBe(fixture);
}

// The SQL fixture is a copy of the extension's `SCHEMA` constant. Where the patched Codex source is
// at hand (RAGON_CODEX_SRC, else the repository's sibling `codex/` checkout) it is compared with the
// copy, so a column the extension adds or renames fails here; with
// RAGON_REQUIRE_REAL=1 a missing source fails instead of skipping (no workflow sets it yet, and
// release-build.yml has no Codex source here, so this test skips there).
describe("the board's schema copy", () => {
  it("is the extension's SCHEMA", (context) => {
    const candidates = [process.env.RAGON_CODEX_SRC, path.resolve(__dirname, "../../../codex"), path.resolve(__dirname, "../../../../codex")].filter((dir): dir is string => !!dir);
    const file = candidates.map((dir) => path.join(dir, "codex-rs/ext/agent-message-board/src/local.rs")).find((candidate) => fs.existsSync(candidate));
    if (!file) {
      if (requireReal()) throw new Error("RAGON_REQUIRE_REAL=1 but the Codex source (RAGON_CODEX_SRC) has no ext/agent-message-board");
      return context.skip();
    }
    expectSchema(fs.readFileSync(file, "utf8"), SCHEMA);
  });

  // bug #5704: a Windows checkout may use CRLF in either file.
  it.fails("compares the schema copy with LF or CRLF in either file", () => {
    const sql = SCHEMA.replaceAll("\r\n", "\n");
    const source = `const SCHEMA: &str = "\n${sql}";\n`;
    const crlfSource = source.replaceAll("\n", "\r\n");
    const crlfSql = sql.replaceAll("\n", "\r\n");
    expectSchema(source, sql);
    expectSchema(crlfSource, crlfSql);
    expectSchema(source, crlfSql);
    expectSchema(crlfSource, sql);
  });
});
