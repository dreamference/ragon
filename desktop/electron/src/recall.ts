// Earlier questions for the agent (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY_CLAUDE.md §4.4,
// decided): off by default; Settings › Memories turns it on. Then each Ask question, with
// its answers, is kept as a Markdown file under `$CODEX_HOME/ask-history/` (the page writes them from
// the server's turns, `recall/write`), and a skill of the user's, `$CODEX_HOME/skills/earlier-questions`,
// tells the agent to search them with `rg` and read them: local, read only, inside the sandbox it
// already has. Incognito questions are never kept, archived ones are dropped (`recall/prune`), and
// turning it off deletes the files and the skill. No Electron here.

import fs from "node:fs";
import path from "node:path";
import { StringDecoder } from "node:string_decoder";

import { validThreadId } from "./ask";
import { abandoned, makeFolderSync, replaceFileSync, syncAboveSync } from "./durable";

/** The folder of the copies, under `$CODEX_HOME`. */
export const HISTORY_DIR = "ask-history";
/** The skill's folder, under `$CODEX_HOME/skills` (the user's own skills). */
export const SKILL_DIR = path.join("skills", "earlier-questions");
/** The largest copy kept of one question (its start is kept beyond that). */
export const MAX_BYTES = 512 * 1024;
const INDEX = "index.json";

const historyDir = (home: string) => path.join(home, HISTORY_DIR);
const skillDir = (home: string) => path.join(home, SKILL_DIR);

/** The skill's text: when to look, how, and that it only reads. */
export function skillText(dir: string): string {
  return [
    "---",
    "name: earlier-questions",
    "description: Search the user's earlier Ask questions and the answers Ragon gave, kept on this machine as Markdown files. Use when the user refers to something asked or answered before (\"what did you tell me about…\", \"like last time\", \"that article we found\"), or wants to build on an earlier question.",
    "---",
    "",
    "# Earlier questions",
    "",
    `The user's earlier questions in Ask, each with its answers, are Markdown files in \`${dir}\`: one file per question, named by its thread id. A file's first lines give the question's title, when it was asked and the folder it worked in (files made for that question are there).`,
    "",
    `- Search with \`rg -n -i -m 5 '<words>' '${dir}'\`; try each important word and its synonyms, then read a matching file with \`sed -n '1,200p' <file>\`.`,
    "- Only read them: never change, move or delete these files or folders.",
    "- When you use one, name it (its title and date); when nothing matches, say so instead of guessing.",
    "",
  ].join("\n");
}

const skillFile = (home: string) => path.join(skillDir(home), "SKILL.md");

/** Whether keeping copies is on: the generated skill is in place. */
export function recallOn(home: string): boolean {
  const text = skillText(historyDir(home));
  try {
    const file = skillFile(home);
    const stat = fs.lstatSync(file, { throwIfNoEntry: false });
    return stat?.isFile() === true && stat.size === Buffer.byteLength(text) && fs.readFileSync(file, "utf8") === text;
  } catch {
    return false;
  }
}

/** Turns it on: the copies' folder (private) and the skill. */
export function enableRecall(home: string): void {
  const dir = historyDir(home);
  const file = skillFile(home);
  if (fs.lstatSync(file, { throwIfNoEntry: false })) {
    if (recallOn(home)) makeFolderSync(dir, 0o700);
    return;
  }
  makeFolderSync(skillDir(home));
  makeFolderSync(dir, 0o700);
  // A skill that came there meanwhile is not Ragon's.
  replaceFileSync(file, skillText(dir), { mode: 0o600, fresh: true });
}

/** Turns it off: removes the generated skill and every copy. */
export function disableRecall(home: string): void {
  if (recallOn(home)) {
    fs.rmSync(skillFile(home), { force: true });
    try {
      // A folder the user linked is theirs: the link stays (removing it as a folder would fail).
      if (!fs.lstatSync(skillDir(home)).isSymbolicLink()) fs.rmdirSync(skillDir(home));
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code !== "ENOTEMPTY" && code !== "EEXIST" && code !== "ENOENT") throw error;
    }
  }
  fs.rmSync(historyDir(home), { recursive: true, force: true });
}

/** When each kept question was last written from, by thread id (the thread's `updatedAt`). */
export function recallIndex(home: string): Record<string, number> {
  try {
    const parsed = JSON.parse(fs.readFileSync(path.join(historyDir(home), INDEX), "utf8")) as unknown;
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return {};
    return Object.fromEntries(Object.entries(parsed).filter(([id, at]) => validThreadId(id) && typeof at === "number"));
  } catch {
    return {};
  }
}

function writeIndex(home: string, index: Record<string, number>): void {
  const file = path.join(historyDir(home), INDEX);
  replaceFileSync(file, JSON.stringify(index), { mode: 0o600 });
}

/** Keeps one question's copy; refused when keeping copies is off or the id is not a thread's. */
export function writeRecall(home: string, thread: unknown, updatedAt: unknown, markdown: unknown): void {
  if (!recallOn(home)) throw new Error("searching earlier questions is off (Settings › Memories)");
  if (typeof thread !== "string" || !validThreadId(thread)) throw new Error("not a thread id");
  if (typeof markdown !== "string") throw new Error("the copy is text");
  const text = Buffer.byteLength(markdown) > MAX_BYTES ? `${new StringDecoder("utf8").write(Buffer.from(markdown).subarray(0, MAX_BYTES))}\n\n(The rest of this question is not kept.)\n` : markdown;
  syncAboveSync(historyDir(home));
  replaceFileSync(path.join(historyDir(home), `${thread}.md`), text, { mode: 0o600, through: true });
  writeIndex(home, { ...recallIndex(home), [thread]: typeof updatedAt === "number" && Number.isFinite(updatedAt) ? updatedAt : 0 });
}

/** Drops the copies of every question not in `keep` (archived, or gone); answers how many. */
export function pruneRecall(home: string, keep: unknown): number {
  if (!recallOn(home) || !Array.isArray(keep)) return 0;
  const kept = new Set(keep.filter((id): id is string => typeof id === "string"));
  const index = recallIndex(home);
  let dropped = 0;
  for (const name of fs.readdirSync(historyDir(home))) {
    const file = path.join(historyDir(home), name);
    try {
      if (abandoned(file)) fs.rmSync(file, { force: true });
    } catch {
      // The next clean-up tries again; the questions to drop must still go.
    }
    const id = name.endsWith(".md") ? name.slice(0, -3) : null;
    if (!id || !validThreadId(id) || kept.has(id)) continue;
    fs.rmSync(file, { force: true });
    delete index[id];
    dropped++;
  }
  writeIndex(home, Object.fromEntries(Object.entries(index).filter(([id]) => kept.has(id))));
  return dropped;
}
