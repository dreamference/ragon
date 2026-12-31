// Plan the whole copy before opening any destination file. Git supplies names and index entries;
// working bytes never pass through Git attributes or line-ending conversion.
import { isUtf8 } from "node:buffer";
import { createHash } from "node:crypto";
import { constants, createReadStream } from "node:fs";
import fs from "node:fs/promises";
import path from "node:path";
import { GitError, git, gitPatch, printedPath } from "./git";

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

async function rejectFilters(root: string, names: Iterable<string>) {
  const paths = [...names];
  if (!paths.length) return;
  const attributes = (await git(root, ["check-attr", "-z", "--stdin", "filter"], Buffer.from(paths.join("\0") + "\0"))).split("\0");
  for (let i = 0; i + 2 < attributes.length; i += 3) {
    if (attributes[i + 2] !== "unspecified" && attributes[i + 2] !== "unset") {
      throw new GitError("Git filter: " + attributes[i]);
    }
  }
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
  await rejectFilters(from, names);
  const destinationIndex = to ? await gitPatch(to, ["ls-files", "--stage", "-z"]) : null;
  const entries = (data: Buffer) => new Map(fields(data).map(record => {
    const tab = record.indexOf("\t");
    return [record.slice(tab + 1), record.slice(0, tab)] as const;
  }));
  const incoming = entries(index);
  const existing = entries(destinationIndex ?? Buffer.alloc(0));
  const dirtyPaths = new Set<string>();
  if (to) {
    // Committed differences and staged deletions can also collide with an ignored file.
    for (const name of fields(await gitPatch(from, ["diff", "--name-only", "--no-renames", "-z", (await git(to, ["rev-parse", "HEAD"])).trim(), "HEAD"]))) {
      if (await stat(path.join(to, name))) throw occupied(name);
      throw new GitError(`The checkouts have different committed versions of ${name}.`);
    }
    for (const deleted of fields(await gitPatch(from, ["diff", "--cached", "--diff-filter=D", "--no-renames", "--name-only", "-z", "HEAD"]))) names.add(deleted);
    await rejectFilters(to, new Set([...names, ...existing.keys()]));
    const dirty = fields(await gitPatch(to, ["status", "--porcelain", "--no-renames", "-z", "--untracked-files=all", "--ignore-submodules=none"], true));
    for (const entry of dirty) {
      const name = entry.slice(3);
      dirtyPaths.add(name);
      const staged = entry[0] !== " " && entry[0] !== "?";
      if ((names.has(name) || (entry.startsWith("D ") && !incoming.has(name))) &&
          (!staged || incoming.get(name) === existing.get(name))) continue;
      throw new GitError(`The destination has uncommitted changes at ${name}.`);
    }
  }
  const paths: string[] = [];
  const replace = new Map<string, string>();
  const displaced = new Set<string>();
  const identical: string[] = [];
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
        if (!target.isFile()) throw occupied(name);
        if (source && target.size === source.size && (target.mode & 0o111) === (source.mode & 0o111) &&
            await digest(input) === await digest(output)) {
          identical.push(name);
          continue;
        }
        const entry = existing.get(name);
        if (!entry || dirtyPaths.has(name)) throw occupied(name);
        await checkOriginal(to, name, entry);
        replace.set(name, entry);
        if (!source) displaced.add(name);
      }
    }
    if (source) paths.push(name);
  }
  return { index, paths, destinationIndex, replace, displaced, identical };
}

// POSIX needs directory entries flushed separately. Windows does not expose directory fsync through Node.
export async function flushDirectory(dir: string) {
  if (process.platform === "win32") return;
  const handle = await fs.open(dir, "r");
  try { await handle.sync(); } finally { await handle.close(); }
}

// Status may overlook edits. Only replace bytes that Git can reproduce from the index.
async function checkOriginal(root: string, name: string, entry: string) {
  const file = await stat(path.join(root, name));
  const [mode, oid, stage] = entry.split(" ");
  if (!file?.isFile() || stage !== "0" || !/^100(644|755)$/.test(mode) ||
      (process.platform !== "win32" && !!(file.mode & 0o111) !== (mode === "100755"))) throw occupied(name);
  await rejectFilters(root, [name]);
  if ((await git(root, ["hash-object", "--no-filters", "--", name])).trim() === oid) return;
  // Built-in conversion can produce different bytes from the stored blob. Do not start any driver.
  const converted = await gitPatch(root, ["cat-file", "--filters", "--path=" + name, oid], true);
  if (converted.length !== file.size || createHash("sha256").update(converted).digest("hex") !==
      await digest(path.join(root, name))) throw occupied(name);
}

export async function copyFiles(from: string, to: string, plan: Awaited<ReturnType<typeof planCopy>>, marker: string) {
  const directories = new Set<string>();
  const copied = new Map<string, { size: number; mtimeMs: number; hash: string }>();
  const common = plan.displaced.size ? path.resolve(to, printedPath(await git(to, ["rev-parse", "--git-common-dir"]))) : null;
  const keptFolder = common && await fs.mkdtemp(path.join(common, "ragon-handoff-" + new Date().toISOString().slice(0, 10) + "-"));
  try {
    for (const name of [...plan.paths, ...plan.displaced]) {
      await safeParents(from, name);
      await safeParents(to, name);
      const output = path.join(to, name);
      const parent = path.dirname(output);
      await fs.mkdir(parent, { recursive: true });
      for (let dir = parent; ; dir = path.dirname(dir)) {
        directories.add(dir);
        if (dir === to) break;
      }
      const original = plan.replace.get(name);
      if (plan.displaced.has(name)) {
        if (await stat(path.join(from, name))) throw new GitError(`Source changed during handoff: ${name}`);
        const kept = path.join(keptFolder!, name);
        await fs.mkdir(path.dirname(kept), { recursive: true });
        await checkOriginal(to, name, original!);
        await fs.rename(output, kept);
        for (let dir = path.dirname(kept); dir !== common; dir = path.dirname(dir)) directories.add(dir);
        directories.add(common!);
        continue;
      }
      const sourcePath = path.join(from, name);
      const input = await fs.open(sourcePath, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
      // Fresh worktrees are private until publication. Existing checkouts get complete files atomically.
      const temp = plan.destinationIndex ? path.join(parent, "." + path.basename(marker)) : output;
      let ownsTemp = false;
      try {
        const entry = await input.stat();
        if (!entry.isFile()) throw new GitError(`Unsupported handoff file: ${name}`);
        // Record the unique temporary name before creating it. A stopped writer's partial bytes
        // can then be moved aside on retry, even when it stopped inside a file.
        if (temp !== output) {
          const receipt = await fs.open(marker + ".next", "wx", 0o600);
          try { await receipt.writeFile(path.relative(to, temp)); await receipt.sync(); }
          finally { await receipt.close(); }
          await fs.rename(marker + ".next", marker + ".path");
          await flushDirectory(path.dirname(marker));
        }
        const dest = await fs.open(temp, "wx", 0o600);
        ownsTemp = temp !== output;
        const hash = createHash("sha256");
        try {
          for await (const chunk of input.createReadStream({ autoClose: false })) {
            hash.update(chunk);
            await dest.writeFile(chunk);
          }
          await dest.chmod(entry.mode & 0o777);
          await dest.sync();
        } finally { await dest.close(); }
        copied.set(name, { size: entry.size, mtimeMs: entry.mtimeMs, hash: hash.digest("hex") });
        if (temp !== output) {
          await safeParents(to, name);
          if (original) {
            await checkOriginal(to, name, original);
            await fs.rename(temp, output);
            ownsTemp = false;
          } else await fs.link(temp, output);
        }
      } finally {
        await input.close();
        if (ownsTemp) await fs.unlink(temp);
      }
    }
    for (const name of plan.displaced) {
      if (await stat(path.join(from, name))) throw new GitError(`Source changed during handoff: ${name}`);
    }
    for (const [name, before] of copied) {
      const file = path.join(from, name);
      const after = await stat(file);
      if (!after?.isFile() || after.size !== before.size || after.mtimeMs !== before.mtimeMs ||
          await digest(file) !== before.hash) throw new GitError(`Source changed during handoff: ${name}`);
    }
    for (const name of plan.identical) {
      const left = path.join(from, name), right = path.join(to, name);
      const a = await stat(left), b = await stat(right);
      if (!a?.isFile() || !b?.isFile() || a.size !== b.size || (a.mode & 0o111) !== (b.mode & 0o111) ||
          await digest(left) !== await digest(right)) throw occupied(name);
    }
    for (const dir of [...directories].sort((a, b) => b.length - a.length)) await flushDirectory(dir);
  } catch (error) {
    if (keptFolder) throw new GitError(`${(error as Error).message} Previous files are kept in ${keptFolder}.`);
    throw error;
  }
  return keptFolder;
}
