// Plan the whole copy before opening any destination file. Git supplies names and index entries;
// working bytes never pass through Git attributes or line-ending conversion.
import { isUtf8 } from "node:buffer";
import { createHash } from "node:crypto";
import { constants, createReadStream } from "node:fs";
import fs from "node:fs/promises";
import path from "node:path";
import { GitError, git, gitPatch } from "./git";

const occupied = (name: string) => new GitError(`The destination already contains ${name}.`);
const fields = (data: Buffer) => {
  if (!isUtf8(data)) throw new GitError("Hand off requires UTF-8 file names.");
  return data.toString().split("\0").filter(Boolean);
};

async function stat(file: string) {
  try { return await fs.lstat(file); }
  catch (error) { if ((error as NodeJS.ErrnoException).code === "ENOENT") return null; throw error; }
}

async function safeParents(root: string, name: string) {
  let dir = root;
  for (const part of name.split("/").slice(0, -1)) {
    dir = path.join(dir, part);
    const entry = await stat(dir);
    if (!entry) break;
    if (!entry.isDirectory()) throw occupied(path.relative(root, dir));
  }
}

async function digest(file: string) {
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest("hex");
}

export async function checkFolder(root: string, relative: string) {
  if (relative) await safeParents(root, relative.split(path.sep).join("/") + "/.");
}

export async function planCopy(from: string, to: string | null, included: string[]) {
  const index = await gitPatch(from, ["ls-files", "--stage", "-z"]);
  const tracked = new Set<string>();
  for (const record of fields(index)) {
    const tab = record.indexOf("\t");
    const name = record.slice(tab + 1);
    if (!/^100(644|755) [0-9a-f]+ 0$/.test(record.slice(0, tab))) throw new GitError(`Unsupported index entry: ${name}`);
    tracked.add(name);
  }
  // An intent-to-add entry has no staged blob; treating its empty blob ID as staged changes its meaning.
  const additions = ["diff", "--cached", "--no-renames", "--name-only", "--diff-filter=A", "-z"];
  const visible = fields(await gitPatch(from, [...additions, "--ita-visible-in-index"]));
  if (visible.length) {
    const staged = new Set(fields(await gitPatch(from, [...additions, "--ita-invisible-in-index"])));
    const intent = visible.find(name => !staged.has(name));
    if (intent) throw new GitError(`Stage or unstage the intent-to-add file before handing off: ${intent}`);
  }
  for (const entry of fields(await gitPatch(from, ["ls-files", "-t", "-z"]))) {
    if (entry.startsWith("S ")) throw new GitError(`Sparse checkout entry cannot be handed off: ${entry.slice(2)}`);
  }
  const other = new Set(fields(await gitPatch(from, ["ls-files", "--others", "--exclude-standard", "-z"])));
  const names = new Set([...tracked, ...other, ...included]);
  if (await stat(path.join(from, ".worktreeinclude"))) names.add(".worktreeinclude");
  const pathsInput = Buffer.from([...names].join("\0") + "\0");
  if (names.size) {
    const attributes = (await git(from, ["check-attr", "-z", "--stdin", "filter"], pathsInput)).split("\0");
    for (let i = 0; i < attributes.length; i += 3) {
      if (attributes[i + 2] === "lfs") throw new GitError(`Git LFS path ${attributes[i]} cannot be handed off.`);
    }
  }
  const destinationIndex = to ? await gitPatch(to, ["ls-files", "--stage", "-z"]) : null;
  if (to) {
    // Committed differences and staged deletions can also collide with an ignored file.
    for (const name of fields(await gitPatch(from, ["diff", "--name-only", "--no-renames", "-z", (await git(to, ["rev-parse", "HEAD"])).trim(), "HEAD"]))) {
      if (await stat(path.join(to, name))) throw occupied(name);
      throw new GitError(`The checkouts have different committed versions of ${name}.`);
    }
    const dirty = fields(await gitPatch(to, ["status", "--porcelain", "--no-renames", "-z", "--untracked-files=all", "--ignore-submodules=none"]));
    for (const entry of dirty) {
      const name = entry.slice(3);
      if (entry.startsWith(" D ") && names.has(name)) continue;
      throw new GitError(`The destination has uncommitted changes at ${name}.`);
    }
    for (const deleted of fields(await gitPatch(from, ["diff", "--cached", "--diff-filter=D", "--no-renames", "--name-only", "-z", "HEAD"]))) names.add(deleted);
  }
  const paths: string[] = [];
  for (const name of names) {
    if (path.isAbsolute(name) || name.split("/").some(part => !part || part === "." || part === ".." || part.toLowerCase() === ".git"))
      throw new GitError(`Unsupported handoff path: ${name}`);
    await safeParents(from, name);
    const input = path.join(from, name);
    const source = await stat(input);
    if (source && !source.isFile()) throw new GitError(`Unsupported handoff file: ${name}`);
    if (to) {
      await safeParents(to, name);
      const output = path.join(to, name);
      const target = await stat(output);
      if (target) {
        if (!source || !target.isFile() || !tracked.has(name) || target.size !== source.size ||
            (target.mode & 0o111) !== (source.mode & 0o111) || await digest(input) !== await digest(output)) throw occupied(name);
        continue;
      }
    }
    if (source) paths.push(name);
  }
  return { index, paths, destinationIndex };
}

// POSIX needs directory entries flushed separately. Windows does not expose directory fsync through Node.
export async function flushDirectory(dir: string) {
  if (process.platform === "win32") return;
  const handle = await fs.open(dir, "r");
  try { await handle.sync(); } finally { await handle.close(); }
}

export async function copyFiles(from: string, to: string, paths: string[]) {
  const directories = new Set<string>();
  for (const name of paths) {
    await safeParents(from, name);
    await safeParents(to, name);
    const output = path.join(to, name);
    await fs.mkdir(path.dirname(output), { recursive: true });
    for (let dir = path.dirname(output); ; dir = path.dirname(dir)) {
      directories.add(dir);
      if (dir === to) break;
    }
    const input = await fs.open(path.join(from, name), constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
    try {
      const entry = await input.stat();
      if (!entry.isFile()) throw new GitError(`Unsupported handoff file: ${name}`);
      const dest = await fs.open(output, "wx", 0o600);
      try {
        for await (const chunk of input.createReadStream({ autoClose: false })) await dest.writeFile(chunk);
        await dest.chmod(entry.mode & 0o777);
        await dest.sync();
      } finally { await dest.close(); }
    } finally { await input.close(); }
  }
  for (const dir of [...directories].sort((a, b) => b.length - a.length)) await flushDirectory(dir);
}
