// Memories one by one (DESKTOP §16 B17): the consolidated files shown and saved, nothing else.
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it, vi } from "vitest";

import { listMemoryFiles, MEMORY_FILE_CAP, writeMemoryFile } from "./memoryfiles";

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

  it("#5944 gives overlapping saves independent staging files", async () => {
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

  it("#6356 saves a file that is not all UTF-8, and still sees a change to it", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-memory-bytes-"));
    const root = path.join(home, "memories");
    const file = path.join(root, "MEMORY.md");
    try {
      fs.mkdirSync(root);
      fs.writeFileSync(file, Buffer.from([0x61, 0xff, 0x62]));
      const [shown] = await listMemoryFiles(home);
      expect(shown.text).toBe("a\ufffdb");
      fs.appendFileSync(file, "c");
      expect(await writeMemoryFile(home, "MEMORY.md", "edited", shown.version)).toBe("changed");
      expect(fs.readFileSync(file)).toEqual(Buffer.from([0x61, 0xff, 0x62, 0x63]));
      const [again] = await listMemoryFiles(home);
      expect(await writeMemoryFile(home, "MEMORY.md", "edited", again.version)).toBeNull();
      expect(fs.readFileSync(file, "utf8")).toBe("edited");
      expect(fs.readdirSync(root)).toEqual(["MEMORY.md"]);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("#6356 refuses a save over a file that has grown past the cap", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-memory-grown-"));
    const root = path.join(home, "memories");
    const file = path.join(root, "MEMORY.md");
    try {
      fs.mkdirSync(root);
      const shown = "x".repeat(MEMORY_FILE_CAP);
      fs.writeFileSync(file, `${shown}y`);
      expect(await writeMemoryFile(home, "MEMORY.md", "edited", createHash("sha256").update(shown).digest("hex"))).toBe("changed");
      expect(fs.statSync(file).size).toBe(MEMORY_FILE_CAP + 1);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("#6356 sees a change between bytes that read back as the same text", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-memory-same-"));
    const root = path.join(home, "memories");
    const file = path.join(root, "MEMORY.md");
    try {
      fs.mkdirSync(root);
      fs.writeFileSync(file, Buffer.from([0x61, 0xff, 0x62]));
      const [shown] = await listMemoryFiles(home);
      fs.writeFileSync(file, Buffer.from([0x61, 0xfe, 0x62]));
      expect(await writeMemoryFile(home, "MEMORY.md", "edited", shown.version)).toBe("changed");
      expect(fs.readFileSync(file)).toEqual(Buffer.from([0x61, 0xfe, 0x62]));
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("#6356 answers that the file changed when it goes away while it is compared", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-memory-gone-"));
    const root = path.join(home, "memories");
    const file = path.join(root, "MEMORY.md");
    try {
      fs.mkdirSync(root);
      fs.writeFileSync(file, "shown");
      const [shown] = await listMemoryFiles(home);
      const real = fs.lstatSync;
      const spy = vi.spyOn(fs, "lstatSync").mockImplementationOnce(((...args: Parameters<typeof real>) => {
        const stat = real(...args);
        fs.rmSync(file);
        return stat;
      }) as typeof real);
      try {
        await expect(writeMemoryFile(home, "MEMORY.md", "edited", shown.version)).resolves.toBe("changed");
      } finally {
        spy.mockRestore();
      }
      expect(fs.readdirSync(root)).toEqual([]);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it.skipIf(process.platform !== "win32").fails("#5944 retries a temporarily refused Memory replacement", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-memory-retry-"));
    const root = path.join(home, "memories");
    const file = path.join(root, "MEMORY.md");
    fs.mkdirSync(root);
    fs.writeFileSync(file, "previous");
    const transient = Object.assign(new Error("rename temporarily refused"), { code: "EPERM" });
    const replace = vi.spyOn(fs.promises, "rename").mockRejectedValueOnce(transient);
    try {
      await writeMemoryFile(home, "MEMORY.md", "updated");
      expect(replace).toHaveBeenCalledTimes(2);
      expect(fs.readFileSync(file, "utf8")).toBe("updated");
      expect(fs.readdirSync(root)).toEqual(["MEMORY.md"]);
    } finally {
      replace.mockRestore();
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
