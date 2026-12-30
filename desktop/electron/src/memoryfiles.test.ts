// Memories one by one (DESKTOP §16 B17): the consolidated files shown and saved, nothing else.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it, vi } from "vitest";

import { listMemoryFiles, writeMemoryFile } from "./memoryfiles";

describe("the memory files", () => {
  it("lists the summary and the index when they exist, and saves an edit of one", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-memories-"));
    expect(await listMemoryFiles(home)).toEqual([]);
    const root = path.join(home, "memories");
    fs.mkdirSync(root);
    fs.writeFileSync(path.join(root, "memory_summary.md"), "## User preferences\n- Short answers.\n");
    fs.writeFileSync(path.join(root, "raw_memories.md"), "not shown");
    const listed = await listMemoryFiles(home);
    expect(listed.map((file) => [file.name, file.text])).toEqual([["memory_summary.md", "## User preferences\n- Short answers.\n"]]);
    await writeMemoryFile(home, "memory_summary.md", "## User preferences\n- Long answers.\n");
    expect(fs.readFileSync(path.join(root, "memory_summary.md"), "utf8")).toBe("## User preferences\n- Long answers.\n");
    expect(fs.readdirSync(root).sort()).toEqual(["memory_summary.md", "raw_memories.md"]);
  });

  it.fails("#5944 gives overlapping saves independent staging files", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-memory-saves-"));
    const root = path.join(home, "memories");
    const file = path.join(root, "MEMORY.md");
    fs.mkdirSync(root);
    fs.writeFileSync(file, "previous");
    const rename = fs.promises.rename.bind(fs.promises);
    let arrive = () => {};
    const bothStaged = new Promise<void>((resolve) => { arrive = resolve; });
    let staged = 0;
    const holdRename = vi.spyOn(fs.promises, "rename").mockImplementation(async (from, to) => {
      if (++staged === 2) arrive();
      await bothStaged;
      return rename(from, to);
    });
    try {
      const results = await Promise.allSettled([
        writeMemoryFile(home, "MEMORY.md", "first"),
        writeMemoryFile(home, "MEMORY.md", "second"),
      ]);
      expect(results).toEqual([{ status: "fulfilled", value: null }, { status: "fulfilled", value: null }]);
      expect(["first", "second"]).toContain(fs.readFileSync(file, "utf8"));
      expect(fs.readdirSync(root)).toEqual(["MEMORY.md"]);
    } finally {
      holdRename.mockRestore();
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("writes nothing else: not another name, not a path, not a file that is gone", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-memories-refuse-"));
    fs.mkdirSync(path.join(home, "memories"));
    await expect(writeMemoryFile(home, "raw_memories.md", "x")).rejects.toThrow("not a memory file");
    await expect(writeMemoryFile(home, "../config.toml", "x")).rejects.toThrow("not a memory file");
    await expect(writeMemoryFile(home, "MEMORY.md", "x")).rejects.toThrow("not there");
    await expect(writeMemoryFile(home, "MEMORY.md", 3)).rejects.toThrow("at most");
  });
});
