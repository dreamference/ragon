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

/** A board file as `ext/agent-message-board` (local.rs) lays it out: its schema, then rows. */
function boardDb(file: string): void {
  const db = new DatabaseSync(file);
  db.exec(SCHEMA);
  db.exec(`INSERT INTO channels VALUES ('b1', 'retry', 'retry', '2015-10-18T09:00:00Z', 1000, '/root');
    INSERT INTO channels VALUES ('gone', 'old', 'old', '2015-10-01T09:00:00Z', 10, '/root');
    INSERT INTO deleted_boards VALUES ('gone');`);
  const post = db.prepare("INSERT INTO posts(board,id,channel,root,author,timestamp,body_search,payload,request_id,request) VALUES(?,?,?,?,?,?,?,?,?,?)");
  post.run("b1", "p1", "retry", "p1", "/root/explorer", 1_760_000_000_000_000, "", JSON.stringify({ metadata: {}, text: "The flaky test sleeps for real." }), "r1", "{}");
  post.run("b1", "p2", "retry", "p1", "/root/reviewer", 1_760_000_060_000_000, "", JSON.stringify({ metadata: {}, text: "Patch backoff() to zero in the test." }), "r2", "{}");
  post.run("gone", "p3", "old", "p3", "/root", 20, "", JSON.stringify({ text: "x" }), "r3", "{}");
  db.close();
}

describe("the agent message board", () => {
  it("finds the file where the server keeps it", () => {
    const home = path.resolve("/home/u/.ragon");
    const configured = path.resolve("/data/sqlite");
    expect(boardFile(home, null, {})).toBe(path.join(home, "agent_message_board_1.sqlite"));
    expect(boardFile(home, configured, {})).toBe(path.join(configured, "agent_message_board_1.sqlite"));
    expect(boardFile(home, configured, { CODEX_SQLITE_HOME: "/env/sqlite" })).toBe(path.join(path.resolve("/env/sqlite"), "agent_message_board_1.sqlite"));
  });

  it("reads boards, channels and posts newest first, leaves deleted boards out, changes nothing", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "board-"));
    const file = path.join(dir, "agent_message_board_1.sqlite");
    boardDb(file);
    const before = fs.readFileSync(file);
    const boards = readBoards(file);
    expect(boards).toHaveLength(1);
    expect(boards[0].channels).toEqual([{ name: "retry", author: "/root", posts: 2 }]);
    expect(boards[0].posts.map((p) => [p.author, p.text])).toEqual([["/root/reviewer", "Patch backoff() to zero in the test."], ["/root/explorer", "The flaky test sleeps for real."]]);
    expect(boards[0].posts[0].root).toBe("p1");
    expect(boards[0].posts[0].at).toBe(1_760_000_060_000);
    expect(fs.readFileSync(file).equals(before)).toBe(true);
    expect(readBoards(path.join(dir, "none.sqlite"))).toEqual([]);
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it("reads a post's text from its payload", () => {
    expect(postText('{"metadata":{},"text":"hi"}')).toBe("hi");
    expect(postText("not json")).toBe("");
  });
});

// The schema above is a copy of the extension's `SCHEMA` constant. Where the patched Codex source is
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
    const found = /const SCHEMA: &str = "\n([\s\S]*?)";/.exec(fs.readFileSync(file, "utf8"));
    expect(found, "SCHEMA constant not found in local.rs").not.toBeNull();
    expect((found as RegExpExecArray)[1]).toBe(SCHEMA);
  });
});
