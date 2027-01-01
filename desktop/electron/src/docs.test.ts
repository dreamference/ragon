// Opening a cited document and managing collections/project knowledge: unit guards for input
// validation and malformed JSON, plus end-to-end execution against the real `ragon` and `ragon-docs`
// binaries over a scratch collection and scratch project knowledge directory (tracker #23).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { type DocsCollection, docsAdd, docsReindex, docsRemove, docsStatus, locate, syncKnowledge } from "./docs";
import { knowledgeCollection, knowledgeFolder, removeKnowledge } from "./knowledge";
import { readProgram } from "../../shared/leader";
import { docsIndexes, realRagon, realRagonDocs, withCleanDocsHome } from "./real-ragon";
import { nodeScript } from "./test-ragon";

const VALID_COUNTS = {
  documents: 3,
  indexed: 3,
  pending: 0,
  failed: 0,
  duplicates: 0,
  skipped: 0,
  chunks: 5,
  embedded: 5,
  needs_ocr_pages: 0,
  needs_ocr_documents: 0,
};

const VALID_COLLECTION: DocsCollection = {
  name: "documents",
  root: "/home/x/Documents",
  enabled: true,
  default: true,
  counts: VALID_COUNTS,
  last_status: "ok",
  last_run: 1700000000,
  disk_bytes: 16384,
};

async function waitForIndexed(ragon: string, name: string, expectedIndexed: number, timeoutMs = 30_000): Promise<DocsCollection> {
  const deadline = Date.now() + timeoutMs;
  let last: unknown = null;
  while (Date.now() < deadline) {
    const status = await docsStatus(ragon);
    last = status;
    const hit = status.collections.find((c) => c.name === name);
    if (hit && hit.counts.indexed === expectedIndexed && hit.counts.pending === 0 && hit.last_status === "ok") {
      return hit;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`timed out waiting for collection ${name} to reach indexed=${expectedIndexed}: ${JSON.stringify(last)}`);
}

describe("a cited document", () => {
  it("is found by its id through ragon docs locate, and rejects malformed answers", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-docs-open-")));
    try {
      const log = path.join(home, "calls.txt");
      const file = path.join(home, "report.pdf");
      const ragon = nodeScript(home, "ragon", `require("fs").appendFileSync(${JSON.stringify(log)}, process.argv.slice(2).join(" ") + "\\n");
if (process.argv[4] === "documents/42") console.log(JSON.stringify({ path: ${JSON.stringify(file)}, kind: "pdf" }));
else if (process.argv[4] === "documents/99") console.log(JSON.stringify({ file: ${JSON.stringify(file)}, kind: "pdf" }));
else { console.error("ragon-docs: no document documents:7"); process.exit(1); }
`);
      await expect(locate(ragon, "documents/42")).resolves.toBe(file);
      await expect(locate(ragon, "documents/99")).rejects.toThrow("gave no answer");
      await expect(locate(ragon, "documents/7")).rejects.toThrow("no document documents:7");
      for (const bad of ["../etc/1", "/etc/passwd", "documents/1.pdf", "documents", 42]) {
        await expect(locate(ragon, bad)).rejects.toThrow("not a document");
      }
      expect(fs.readFileSync(log, "utf8").trim().split("\n")).toEqual([
        "docs locate documents/42 --json",
        "docs locate documents/99 --json",
        "docs locate documents/7 --json",
      ]);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("manages the collections through ragon docs, validating status JSON keys and input paths", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-docs-settings-")));
    try {
      const log = path.join(home, "calls.txt");
      const modeFile = path.join(home, "mode.txt");
      const ragon = nodeScript(home, "ragon", `const fs = require("fs");
fs.appendFileSync(${JSON.stringify(log)}, process.argv.slice(2).join(" ") + "\\n");
const mode = fs.existsSync(${JSON.stringify(modeFile)}) ? fs.readFileSync(${JSON.stringify(modeFile)}, "utf8").trim() : "ok";
if (process.argv[3] === "status") {
  if (mode === "bad-top") console.log(JSON.stringify({ items: [], runtime_missing: null }));
  else if (mode === "bad-counts") console.log(JSON.stringify({ collections: [{ ...${JSON.stringify(VALID_COLLECTION)}, counts: { ready: 3 } }], runtime_missing: null }));
  else console.log(JSON.stringify({ collections: [${JSON.stringify(VALID_COLLECTION)}], runtime_missing: null }));
} else if (process.argv[3] === "add" && process.argv[4] === "/home/x/Downloads/ssh") {
  console.error("ragon-docs: /home/x/.ssh is never indexed");
  process.exit(1);
} else {
  console.log("done");
}
`);
      await expect(docsStatus(ragon)).resolves.toEqual({ collections: [VALID_COLLECTION], runtime_missing: null });
      fs.writeFileSync(modeFile, "bad-top");
      await expect(docsStatus(ragon)).rejects.toThrow("gave no answer");
      fs.writeFileSync(modeFile, "bad-counts");
      await expect(docsStatus(ragon)).rejects.toThrow("gave no answer");
      await expect(docsAdd(ragon, "/home/x/Notes")).resolves.toBe("done");
      await expect(docsAdd(ragon, "/home/x/Downloads/ssh")).rejects.toThrow("never indexed");
      await expect(docsRemove(ragon, "notes")).resolves.toBe("done");
      await expect(docsReindex(ragon, "documents")).resolves.toBe("done");
      await expect(docsAdd(ragon, "relative/folder")).rejects.toThrow("full path");
      await expect(docsRemove(ragon, "../x")).rejects.toThrow("not a collection");
      expect(fs.readFileSync(log, "utf8").trim().split("\n")).toEqual([
        "docs status --json",
        "docs status --json",
        "docs status --json",
        "docs add /home/x/Notes",
        "docs add /home/x/Downloads/ssh",
        "docs remove notes",
        "docs reindex documents",
      ]);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
});

const ragon = realRagon();
const ragonDocs = realRagonDocs(ragon);

describe.skipIf(!ragon || !ragonDocs || !docsIndexes(ragonDocs))("local file index and project knowledge against real ragon and ragon-docs", () => {
  it("runs docsStatus, docsAdd, docsReindex, docsRemove, syncKnowledge and locate over scratch collections without deleting source files", async () => {
    await withCleanDocsHome(ragonDocs as string, async (home, codexHome) => {
      const launcher = ragon as string;
      expect((await docsStatus(launcher)).collections).toEqual([]);

      // 1. Local file index: docsAdd -> background index -> docsStatus -> locate -> docsReindex -> docsRemove.
      const papers = path.join(home, "papers");
      fs.mkdirSync(papers);
      const guide = path.join(papers, "guide.md");
      const guideText = "# Deployment guide\n\nRotate the signing key every ninety days.\n";
      fs.writeFileSync(guide, guideText);

      await expect(docsAdd(launcher, papers)).resolves.toContain("Added `papers`");
      const indexedPapers = await waitForIndexed(launcher, "papers", 1);
      expect(indexedPapers.root).toBe(fs.realpathSync.native(papers));
      expect(indexedPapers.enabled).toBe(true);
      expect(indexedPapers.default).toBe(false);
      expect(typeof indexedPapers.last_run).toBe("number");
      expect(indexedPapers.disk_bytes).toBeGreaterThan(0);
      expect(indexedPapers.counts.documents).toBe(1);
      expect(indexedPapers.counts.chunks).toBeGreaterThanOrEqual(1);
      expect(indexedPapers.counts.embedded).toBeGreaterThanOrEqual(1);

      await expect(locate(launcher, "papers/1")).resolves.toBe(fs.realpathSync.native(guide));
      await expect(locate(launcher, "papers/99")).rejects.toThrow("no document papers:99");

      const sshDir = path.join(home, ".ssh");
      fs.mkdirSync(sshDir);
      await expect(docsAdd(launcher, sshDir)).rejects.toThrow(/\.ssh/);
      await expect(docsAdd(launcher, "relative/folder")).rejects.toThrow("full path");

      const extra = path.join(papers, "extra.md");
      fs.writeFileSync(extra, "# Extra\n\nSecond document added before rebuild.\n");
      await expect(docsReindex(launcher, "papers")).resolves.toContain("Rebuilding `papers`");
      await waitForIndexed(launcher, "papers", 2);
      expect(fs.existsSync(path.join(codexHome, "docs", "papers.db"))).toBe(true);

      await expect(docsRemove(launcher, "papers")).resolves.toContain("Removed `papers`");
      expect((await docsStatus(launcher)).collections.map((c) => c.name)).not.toContain("papers");
      expect(fs.existsSync(path.join(codexHome, "docs", "papers.db"))).toBe(false);
      await expect(locate(launcher, "papers/1")).rejects.toThrow();
      // Source files are untouched after collection removal (b-file-01).
      expect(fs.readFileSync(guide, "utf8")).toBe(guideText);
      expect(fs.existsSync(extra)).toBe(true);

      // 2. Project Knowledge ($CODEX_HOME/projects/<id>/knowledge): syncKnowledge create, update, locate, and 0-file removal.
      const kFolder = knowledgeFolder(codexHome, "proj-1");
      const kName = knowledgeCollection("proj-1");
      fs.mkdirSync(kFolder, { recursive: true });
      const alpha = path.join(kFolder, "alpha.md");
      const alphaText = "# Alpha\n\nThe quarterly review is on Tuesday.\n";
      fs.writeFileSync(alpha, alphaText);

      await syncKnowledge(launcher, kFolder, kName, 1);
      await waitForIndexed(launcher, kName, 1);
      await expect(locate(launcher, `${kName}/1`)).resolves.toBe(fs.realpathSync.native(alpha));

      const beta = path.join(kFolder, "beta.md");
      const betaText = "# Beta\n\nSign the manifest before publishing.\n";
      fs.writeFileSync(beta, betaText);
      await syncKnowledge(launcher, kFolder, kName, 2);
      await waitForIndexed(launcher, kName, 2);
      // A rebuild numbers the documents anew, so only the pair is certain, not which number each file has.
      const cited = await Promise.all([1, 2].map((id) => locate(launcher, `${kName}/${id}`)));
      expect(cited.sort()).toEqual([alpha, beta].map((file) => fs.realpathSync.native(file)));

      await syncKnowledge(launcher, kFolder, kName, 0);
      expect((await docsStatus(launcher)).collections.map((c) => c.name)).not.toContain(kName);
      await expect(locate(launcher, `${kName}/1`)).rejects.toThrow();
      await expect(docsRemove(launcher, "../x")).rejects.toThrow("not a collection");
      // Project knowledge files remain on disk when the index collection is removed.
      expect(fs.readFileSync(alpha, "utf8")).toBe(alphaText);
      expect(fs.readFileSync(beta, "utf8")).toBe(betaText);
    });
  }, 120_000);

  /** The files of `collection` a search finds with the word `marker` in their text. */
  const found = (launcher: string, collection: string, marker: string): string[] => {
    const answer = readProgram(launcher, ["docs", "search", marker, "--collection", collection, "--json"], { timeout: 60_000 });
    return (JSON.parse(answer) as { hits: { path: string; text: string }[] }).hits.filter((hit) => hit.text.includes(marker)).map((hit) => path.basename(hit.path));
  };
  const write = (folder: string, name: string, marker: string) => {
    fs.mkdirSync(folder, { recursive: true });
    fs.writeFileSync(path.join(folder, name), `# ${name}\n\nThe word of this page is ${marker}.\n`);
  };

  it("no longer finds a knowledge file that was removed, and still finds the one beside it (bug #7167, D04)", async () => {
    await withCleanDocsHome(ragonDocs as string, async (_home, codexHome) => {
      const launcher = ragon as string;
      const [folder, name] = [knowledgeFolder(codexHome, "p-1"), knowledgeCollection("p-1")];
      write(folder, "stays.md", "larkspurmark");
      write(folder, "goes.md", "foxglovemark");
      await syncKnowledge(launcher, folder, name, 2);
      await waitForIndexed(launcher, name, 2);
      expect([found(launcher, name, "larkspurmark"), found(launcher, name, "foxglovemark")]).toEqual([["stays.md"], ["goes.md"]]);

      await syncKnowledge(launcher, folder, name, (await removeKnowledge(codexHome, "p-1", "goes.md")).length);
      await waitForIndexed(launcher, name, 1);
      expect([found(launcher, name, "larkspurmark"), found(launcher, name, "foxglovemark")]).toEqual([["stays.md"], []]);
      await expect(locate(launcher, `${name}/1`)).resolves.toBe(path.join(folder, "stays.md"));
    });
  }, 120_000);

  it("says that an indexed folder which was moved away cannot be read, and finds nothing in it (bug #7167, D14)", async () => {
    await withCleanDocsHome(ragonDocs as string, async (home) => {
      const launcher = ragon as string;
      const papers = path.join(home, "papers");
      write(papers, "guide.md", "larkspurmark");
      await docsAdd(launcher, papers);
      await waitForIndexed(launcher, "papers", 1);
      expect(found(launcher, "papers", "larkspurmark")).toEqual(["guide.md"]);

      fs.renameSync(papers, path.join(home, "elsewhere"));
      expect(() => readProgram(launcher, ["docs", "index", "--collection", "papers"], { timeout: 60_000 })).toThrow("Command failed");
      const status = await docsStatus(launcher);
      const [gone] = status.collections;
      expect(gone.last_status).toContain(`failed: ${papers} is not `);
      expect(found(launcher, "papers", "larkspurmark")).toEqual([]);
      const receipt = process.env.RAGON_DOCS_MOVED_STATUS;
      if (receipt) fs.writeFileSync(receipt, JSON.stringify(status));
    });
  }, 120_000);

  const LONG = "quarterly-report-of-the-northern-region-x";

  // Both are one collection, whose folder stays the first project's: the second finds the first one's text and not its own.
  it.fails("finds in each of two projects with long ids that one's own files (bug #7167, D16)", async () => {
    const hits = await withCleanDocsHome(ragonDocs as string, async (_home, codexHome) => {
      const launcher = ragon as string;
      const names = [`${LONG}-one`, `${LONG}-two`].map(knowledgeCollection);
      for (const [at, id] of [`${LONG}-one`, `${LONG}-two`].entries()) {
        const folder = knowledgeFolder(codexHome, id);
        write(folder, `${at}.md`, ["larkspurmark", "foxglovemark"][at]);
        await syncKnowledge(launcher, folder, names[at], 1);
        await waitForIndexed(launcher, names[at], 1);
      }
      return names.map((name) => ["larkspurmark", "foxglovemark"].map((marker) => found(launcher, name, marker)));
    });
    expect(hits).toEqual([[["0.md"], []], [[], ["1.md"]]]);
  }, 120_000);
});
