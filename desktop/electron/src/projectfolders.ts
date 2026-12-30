// A project's own folder in the desktop app (the New project dialog, owner rulings 2026-12-20): a
// project is made from its name alone, in `<home>/ragon-projects/<account>/<name made safe>`, where
// `<home>` holds `ragon`'s home and `<account>` is the account the home serves (`local` when none).
// The same rules as `ragon web`'s (ragon-rs/web/src/project_folders.rs): a second project of the
// same name is refused; files are written only inside such a folder, by a relative path that never
// leaves it (no `..`, absolute path, backslash, colon, `.git`, or link on the way), 25 MB at most.
import fs from "node:fs/promises";
import path from "node:path";

export const PROJECTS_FOLDER = "ragon-projects";
export const NO_ACCOUNT = "local";
/** The largest file written into a project (the limit of a project's knowledge files). */
export const FILE_LIMIT = 25 * 1024 * 1024;
export const MAX_DEPTH = 32;
const MAX_NAME = 64;
const RESERVED = new Set(["con", "prn", "aux", "nul", ...[1, 2, 3, 4, 5, 6, 7, 8, 9].flatMap((n) => [`com${n}`, `lpt${n}`])]);

/** A refusal the page shows as it is; `code` matches `ragon web`'s. */
export class Refusal extends Error {
  constructor(readonly code: string, message: string) {
    super(message);
  }
}

const PROJECT_CHAR = /[\p{L}\p{N}_]/u;
const LEGACY_WEB_CHAR = /[\p{Alphabetic}\p{N}_]/u;

function folderSlug(lower: string, kept: RegExp): string | null {
  let out = "";
  let gap = false;
  for (const char of lower) {
    if (kept.test(char)) {
      if (gap && out) out += "-";
      gap = false;
      out += char;
    } else {
      gap = true;
    }
  }
  out = Array.from(out).slice(0, MAX_NAME).join("").replace(/^[-_]+|[-_]+$/g, "");
  if (!out) return null;
  return RESERVED.has(out) ? `${out}-project` : out;
}

/** Existing account directory spelling. */
export function safeFolderName(name: string): string | null {
  return folderSlug(name.toLowerCase(), PROJECT_CHAR);
}

/** Project names follow Web: NFC first, then lowercase each Unicode scalar independently. */
function scalarLower(name: string): string {
  return Array.from(name, (char) => char.toLowerCase()).join("");
}

/** The account segment: the served account's user name made safe (`web/served-account.json` in `ragon`'s home), else `local`. */
export async function accountSegment(codexHome: string): Promise<string> {
  try {
    const served = JSON.parse(await fs.readFile(path.join(codexHome, "web", "served-account.json"), "utf8")) as { username?: unknown; user_id?: unknown };
    const name = typeof served.username === "string" ? served.username : typeof served.user_id === "string" ? served.user_id : "";
    return safeFolderName(name) ?? NO_ACCOUNT;
  } catch {
    return NO_ACCOUNT;
  }
}

export function accountDir(codexHome: string, account: string): string {
  return path.join(path.dirname(codexHome), PROJECTS_FOLDER, account);
}

/** A directory's real path when it is one and not a link. */
async function realDir(place: string): Promise<string | null> {
  const stats = await fs.lstat(place).catch(() => null);
  if (!stats?.isDirectory()) return null;
  return fs.realpath(place).catch(() => null);
}

/** Makes the project's folder and answers its path; a name the account already has is refused. */
export async function createFolder(codexHome: string, account: string, name: string): Promise<string> {
  const normalized = name.normalize("NFC");
  const folder = folderSlug(scalarLower(normalized), PROJECT_CHAR);
  if (!folder || name.length > 200) throw new Refusal("no-name", "Give the project a name with at least one letter or digit.");
  const dir = accountDir(codexHome, account);
  await fs.mkdir(dir, { recursive: true, mode: 0o700 });
  const real = await realDir(dir);
  if (!real) throw new Refusal("not-own", "Files go into a project Ragon made for you, and that is not one.");
  const place = path.join(real, folder);
  const taken = () => new Refusal("taken", `You already have a project called ${name.trim()}.`);
  const legacy = new Set([name, normalized, name.normalize("NFD")].flatMap((spelling) => [
    safeFolderName(spelling),
    folderSlug(scalarLower(spelling), LEGACY_WEB_CHAR),
  ]));
  legacy.delete(folder);
  for (const alias of legacy) {
    if (alias === null) continue;
    const exists = await fs.lstat(path.join(real, alias)).catch((error: NodeJS.ErrnoException) => {
      if (error.code === "ENOENT") return null;
      throw error;
    });
    if (exists) throw taken();
  }
  try {
    await fs.mkdir(place);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "EEXIST") throw taken();
    throw error;
  }
  return place;
}

/** The project folder `asked` names when it is one of this account's: directly inside its folder, not a link, not hidden. */
export async function ownFolder(codexHome: string, account: string, asked: string): Promise<string | null> {
  if (typeof asked !== "string" || !path.isAbsolute(asked)) return null;
  const dir = await realDir(accountDir(codexHome, account));
  const folder = await realDir(asked);
  if (!dir || !folder) return null;
  return path.dirname(folder) === dir && !path.basename(folder).startsWith(".") ? folder : null;
}

/** Takes back an empty folder `createFolder` made (the project itself could not be made). */
export async function removeEmptyFolder(codexHome: string, account: string, asked: string): Promise<boolean> {
  const folder = await ownFolder(codexHome, account, asked);
  if (!folder) throw new Refusal("not-own", "Files go into a project Ragon made for you, and that is not one.");
  return fs.rmdir(folder).then(() => true, () => false);
}

/** The parts of a relative path that stays inside the project. */
export function relativeParts(relative: string): string[] {
  const parts = typeof relative === "string" ? relative.split("/") : [];
  const bad = !relative || parts.length > MAX_DEPTH || parts.some((part) =>
    !part || part === "." || part === ".." || part.toLowerCase() === ".git" || /[. ]$/.test(part) || RESERVED.has(part.split(".")[0].replace(/ +$/, "").toLowerCase()) || /[\\:\p{Cc}]/u.test(part) || Buffer.byteLength(part) > 255);
  if (bad) throw new Refusal("bad-path", `${String(relative).slice(0, 200)} cannot be added to the project.`);
  return parts;
}

/** Writes one file into a project's folder; its folders are made, a taken name gets ` (2)` …; answers the relative path written. */
export async function writeProjectFile(codexHome: string, account: string, asked: string, relative: string, bytes: Buffer): Promise<string> {
  const folder = await ownFolder(codexHome, account, asked);
  if (!folder) throw new Refusal("not-own", "Files go into a project Ragon made for you, and that is not one.");
  const parts = relativeParts(relative);
  if (bytes.length > FILE_LIMIT) throw new Refusal("too-large", `${relative} is larger than ${FILE_LIMIT >> 20} MB.`);
  const file = parts.pop()!;
  let place = folder;
  for (const dir of parts) {
    place = path.join(place, dir);
    const stats = await fs.lstat(place).catch(() => null);
    if (!stats) await fs.mkdir(place);
    else if (!stats.isDirectory()) throw new Refusal("bad-path", `${relative} cannot be added to the project.`);
  }
  const extension = path.extname(file) && path.extname(file) !== file ? path.extname(file) : "";
  const stem = extension ? file.slice(0, -extension.length) : file;
  const directory = await fs.lstat(place, { bigint: true });
  const resolved = await fs.realpath(place);
  const inside = path.relative(folder, resolved);
  if (!directory.isDirectory() || inside === ".." || inside.startsWith(".." + path.sep) || path.isAbsolute(inside)) {
    throw new Refusal("bad-path", `${relative} cannot be added to the project.`);
  }
  const staging = await fs.mkdtemp(path.join(place, ".ragon-upload-"));
  const temporary = path.join(staging, "upload");
  try {
    await fs.writeFile(temporary, bytes, { flag: "wx" });
    for (let count = 1; ; count++) {
      const current = await fs.lstat(place, { bigint: true });
      if (!current.isDirectory() || directory.dev !== current.dev || directory.ino !== current.ino ||
          await fs.realpath(place) !== resolved) {
        throw new Refusal("bad-path", `${relative} cannot be added to the project.`);
      }
      const name = count === 1 ? file : `${stem} (${count})${extension}`;
      try {
        // Publish only the complete file, without replacing an entry already at this name.
        await fs.link(temporary, path.join(place, name));
        return [...parts, name].join("/");
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
      }
    }
  } finally {
    await fs.rm(staging, { recursive: true, force: true });
  }
}
