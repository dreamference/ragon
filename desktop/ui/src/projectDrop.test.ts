import { describe, expect, it } from "vitest";

import { MAX_FILES, itemsFromEntries, type DropEntry } from "./projectDrop";

const file = (name: string): DropEntry => ({ name, isFile: true, isDirectory: false, file: (done) => done(new File([name], name)) });
// A directory whose reader answers in batches of two, as browsers answer in batches, then none.
const folder = (name: string, entries: DropEntry[]): DropEntry => ({
  name, isFile: false, isDirectory: true,
  createReader: () => {
    let at = 0;
    return { readEntries: (done) => done(entries.slice(at, (at += 2))) };
  },
});

describe("dropped files and folders", () => {
  it("keeps a dropped folder's layout from its own name and leaves .git out", async () => {
    const tree = folder("site", [file("index.html"), folder("css", [file("main.css")]), folder(".git", [file("HEAD")]), file("README.md")]);
    const { items, truncated } = await itemsFromEntries([tree, file("notes.txt")]);
    expect(truncated).toBe(false);
    expect(items.map((item) => [item.name, item.folder, item.files.map((each) => each.path)])).toEqual([
      ["site", true, ["site/index.html", "site/css/main.css", "site/README.md"]],
      ["notes.txt", false, ["notes.txt"]],
    ]);
  });

  it("stops at the file limit and says it did", async () => {
    const many = folder("many", Array.from({ length: 5 }, (_, index) => file(`f${index}`)));
    const { items, truncated } = await itemsFromEntries([many], MAX_FILES - 3);
    expect(items[0].files).toHaveLength(3);
    expect(truncated).toBe(true);
  });
});
