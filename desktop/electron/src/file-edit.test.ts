import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { expect, it, vi } from "vitest";

import { FileEdits } from "./file-edit";

it.fails("failed_save_preserves_original_bytes (bug #5606)", async () => {
  const folder = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "file-save-")));
  const file = path.join(folder, "note.txt");
  const original = Buffer.from("original bytes");
  const edits = new FileEdits();
  const open = fs.open.bind(fs);
  try {
    await fs.writeFile(file, original);
    const fault = vi.spyOn(fs, "open").mockImplementation(async (...args) => {
      const handle = await open(...args);
      vi.spyOn(handle, "writeFile").mockImplementationOnce(async (data) => {
        await handle.write(Buffer.from(data as Uint8Array).subarray(0, 3));
        throw Object.assign(new Error("No space left"), { code: "ENOSPC" });
      });
      return handle;
    });
    try {
      await expect(edits.save(file, [folder], original.toString("base64"), "new text"))
        .rejects.toMatchObject({ code: "ENOSPC" });
    } finally {
      fault.mockRestore();
    }
    expect(await fs.readFile(file)).toEqual(original);
    expect(await fs.readdir(folder)).toEqual(["note.txt"]);
    await expect(edits.save(file, [folder], original.toString("base64"), "new text"))
      .resolves.toEqual({ saved: true });
    expect(await fs.readFile(file, "utf8")).toBe("new text");
  } finally {
    await fs.rm(folder, { recursive: true, force: true });
  }
});
