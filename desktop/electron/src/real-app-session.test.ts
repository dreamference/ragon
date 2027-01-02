import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { filesHolding } from "../e2e/real-app-session";

let home: string;

beforeEach(() => {
  home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-files-holding-"));
});

afterEach(() => {
  vi.restoreAllMocks();
  fs.rmSync(home, { recursive: true, force: true });
});

test.fails("skips a file that disappears after listing (#7278)", () => {
  const vanished = path.join(home, "queue_1.sqlite-wal");
  fs.writeFileSync(vanished, "marker");
  fs.writeFileSync(path.join(home, "retained.txt"), "marker");
  const readFile = fs.readFileSync;
  vi.spyOn(fs, "readFileSync").mockImplementation((...args) => {
    if (args[0] === vanished) fs.unlinkSync(vanished);
    return readFile(...args);
  });

  expect(filesHolding(home, "marker")).toEqual(["retained.txt"]);
  expect(fs.existsSync(vanished)).toBe(false);
});

test("propagates read errors other than ENOENT", () => {
  const unreadable = path.join(home, "unreadable.txt");
  fs.writeFileSync(unreadable, "marker");
  const denied = Object.assign(new Error("permission denied"), { code: "EACCES" });
  const readFile = fs.readFileSync;
  vi.spyOn(fs, "readFileSync").mockImplementation((...args) => {
    if (args[0] === unreadable) throw denied;
    return readFile(...args);
  });

  expect(() => filesHolding(home, "marker")).toThrow(denied);
});
