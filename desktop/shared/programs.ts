// How a program is named on Windows. A bare name is looked for in the working folder first, and one without
// a drive on the drive of that folder: a project's. A program that was named in full, or found once, is
// started as exactly that file or not at all: endings are added only while a bare name is looked up, and a
// name that begins at the root of no drive is refused. leader.ts starts what is found here.

import fs from "node:fs";
import path from "node:path";

/** A Windows path that names one place whatever folder it is read in: with its drive, or on a share. */
export const FULL = /^(?:[A-Za-z]:[\\/]|[\\/]{2}[^\\/])/;

/** Where Windows is: `SystemRoot`, or the usual folder where that names no full path. */
export function systemRoot(env: NodeJS.ProcessEnv = process.env): string {
  return FULL.test(env.SystemRoot ?? "") ? env.SystemRoot! : "C:\\Windows";
}

/** A program of Windows itself, by its full name; `name` may hold a folder below `System32`. */
export function systemProgram(name: string, env: NodeJS.ProcessEnv = process.env): string {
  return `${systemRoot(env)}\\System32\\${name}`;
}

/** The shell a user's own command runs in: `ComSpec` where that is a full name, or the system's own. A script's shell is always that one. */
export function commandShell(env: NodeJS.ProcessEnv = process.env): string {
  return FULL.test(env.ComSpec ?? "") ? env.ComSpec! : systemProgram("cmd.exe", env);
}

/**
 * The names a program is looked up by in a folder on Windows, in Node's order: endings are added to a bare
 * name only, and to none that has a program's ending. A name that says a folder is that one file.
 */
export function bareNames(name: string): string[] {
  if (/[\\/:]/.test(name) || /\.(?:com|exe|cmd|bat)$/i.test(name)) return [name];
  return [...(hasEnding(name) ? [name] : []), `${name}.com`, `${name}.exe`];
}

/** Whether Node on Windows starts `file` as it is; it never does without an ending. */
export function hasEnding(file: string): boolean {
  return /\../.test(path.win32.basename(file));
}

/** A full name that Windows reads as it is written: it drops dots and spaces at the end, and so starts another file. */
export function isExact(file: string): boolean {
  return FULL.test(file) && !/[. ]$/.test(file);
}

/** Whether Windows runs `file` by cmd.exe, as a script. */
export function isBatch(file: string): boolean {
  return /\.(?:cmd|bat)$/i.test(file);
}

/** The folders of a Windows PATH a program is looked for in: those named in full only. */
export function pathFolders(search: string): string[] {
  return search.split(";").map((folder) => folder.trim().replace(/^"(.*)"$/, "$1")).filter((folder) => FULL.test(folder));
}

/**
 * The full name of the program `file` stands for on Windows, or null: exactly that file where it says a folder, which
 * must be in full, else the one found on `search`. Never one in a working folder, and never one on whatever drive that is.
 */
export function findProgram(file: string, search: string): string | null {
  const candidates = /[\\/:]/.test(file) ? [file]
    : pathFolders(search).flatMap((folder) => bareNames(file).map((name) => `${folder.replace(/[\\/]+$/, "")}${path.sep}${name}`));
  return candidates.find((candidate) => isExact(candidate) && fs.statSync(candidate, { throwIfNoEntry: false })?.isFile()) ?? null;
}

/**
 * One argument quoted for cmd.exe, for running a `.cmd`/`.bat` file (Node runs those only through a shell).
 * cmd.exe puts in the value of `%NAME%` between quotes too, and has no sign that prevents it: each `%` is
 * followed by an empty part of `%cd%`, so that no name stands between two of them (as Rust's library does).
 * The program behind the script reads the quotes again: backslashes before one count double there, and `""` is a
 * quote for both, where `\"` would end the quoted part for cmd.exe.
 * @throws where `arg` holds a line break: cmd.exe's line ends there, whatever the quotes
 */
export function quoteForCmd(arg: string): string {
  if (/[\r\n]/.test(arg)) {
    throw Object.assign(new TypeError("Text with a line break cannot be given to a script (.cmd or .bat) on Windows. Put it on one line."), { code: "ERR_INVALID_ARG_VALUE" });
  }
  if (/^[\w./:=@,+-]+$/.test(arg)) return arg;
  return `"${arg.replace(/(\\*)"/g, '$1$1""').replace(/\\+$/, "$&$&").replace(/%/g, "%%cd:~,%")}"`;
}

/** What `quoteForCmd` was given. */
export function unquoteForCmd(quoted: string): string {
  const inside = /^"(.*)"$/s.exec(quoted);
  return inside ? inside[1].replaceAll("%%cd:~,%", "%").replace(/(\\+)\1$/, "$1").replace(/(\\*)\1""/g, '$1"') : quoted;
}
