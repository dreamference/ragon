// Stand-ins for `ragon` in the main process's tests: a Node script, made runnable the way the
// platform runs things: with a shebang and the executable bit on Linux and macOS, through a `.cmd`
// next to it on Windows (which has neither). Not a test itself.

import fs from "node:fs";
import path from "node:path";

// Where this runs, also while a test stands the platform in.
const WINDOWS = path.sep === "\\";

/** Writes `source` (JavaScript for Node) as the runnable `name` in `dir`; returns what to run. */
export function nodeScript(dir: string, name: string, source: string): string {
  const realDir = fs.realpathSync.native(dir);
  if (WINDOWS) {
    fs.writeFileSync(path.join(realDir, `${name}.js`), source);
    const runner = path.join(realDir, `${name}.cmd`);
    fs.writeFileSync(runner, `@"${process.execPath}" "%~dp0${name}.js" %*\r\n`);
    return runner;
  }
  const file = path.join(realDir, name);
  fs.writeFileSync(file, `#!/usr/bin/env node\n${source}`);
  fs.chmodSync(file, 0o755);
  return file;
}

/**
 * Linux and macOS, with the platform stood in as Windows: a stand-in for the PowerShell that holds a call
 * (shared/leader.ts). It says `says`, as far as the real one had come when it was lost, and runs no program:
 * `prints` is what that had printed. A command line that has `well.when` in it ends well, with its own answer.
 * Returns the `SystemRoot` under which it is found (with two slashes: here the same folder, and by the rules of
 * Windows a full name), and which command lines it was given to start.
 */
export function holderStandIn(dir: string, told: { says: string; prints?: string; errors?: string; stays?: boolean; statusDelay?: number; delayReply?: { when: string; ms: number }; well?: { when: string; prints: string } }): { root: string; started: () => string[]; programs: () => string[] } {
  const root = path.join(dir, "Windows");
  const log = path.join(dir, "started");
  fs.mkdirSync(`${root}\\System32`);
  fs.writeFileSync(`${root}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe`, `#!${process.execPath}
const fs = require("fs");
const told = ${JSON.stringify(told)};
let said = "";
process.stdin.on("data", (part) => {
  said += part;
  if (!said.includes("\\n")) return;
  const [program, prefix, , , , , , script, tail] = said.trimEnd().split(" ").map((word) => Buffer.from(word, "base64").toString());
  const line = script ? prefix + '"' + script + '"' + tail : prefix;
  const well = told.well && line.includes(told.well.when);
  const says = well ? "starting\\nstarted\\nexit 0\\nreleased\\n" : told.says;
  if (says.startsWith("starting")) {
    fs.appendFileSync(${JSON.stringify(log)}, line + "\\n");
    fs.appendFileSync(${JSON.stringify(`${log}-programs`)}, program + "\\n");
  }
  const reply = () => {
    if (well || told.prints) fs.writeSync(3, well ? told.well.prints : told.prints);
    if (!well && told.errors) fs.writeSync(4, told.errors);
    const answer = () => {
      if (says) fs.writeSync(5, says);
      if (well || !told.stays) process.exit(0);
    };
    if (told.statusDelay) setTimeout(answer, told.statusDelay);
    else answer();
  };
  if (told.delayReply && line.includes(told.delayReply.when)) setTimeout(reply, told.delayReply.ms);
  else reply();
});
`, { mode: 0o755 });
  const lines = (file: string) => (fs.existsSync(file) ? fs.readFileSync(file, "utf8").trim().split("\n") : []);
  return { root: `/${root}`, started: () => lines(log), programs: () => lines(`${log}-programs`) };
}

/** What a holder that runs programs was told: the program, how long it is held, its console, its input, and the script behind a shell. */
export interface Told { program: string; line: string; hold: string; window: string; input: string; script: string }

/**
 * Linux and macOS: a stand-in for the holder that does run what it is told, as the real one does, and tells of it.
 * The program's arguments must need no quotes. `root` is the `SystemRoot` it is found under.
 * With `job`, what "tree" holds ends with the holder, all that it started, unless the holder let it go: as in the
 * real one's job, here a process group of its own and a program that waits for the holder's end.
 */
export function runningHolder(dir: string, { job = false } = {}): { root: string; told: () => Told[] } {
  const root = path.join(dir, "Windows");
  const log = path.join(dir, "told");
  fs.mkdirSync(`${root}\\System32`, { recursive: true });
  const holder = `${root}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe`;
  // Fill missing outputs before Node can reuse their descriptors for its event loop.
  fs.writeFileSync(holder, `#!/bin/sh
(: >&3) 2>/dev/null || exec 3>/dev/null
(: >&4) 2>/dev/null || exec 4>/dev/null
exec "$0.cjs" "$@"
`, { mode: 0o755 });
  fs.writeFileSync(`${holder}.cjs`, `#!${process.execPath}
const fs = require("fs");
let said = "";
let told = false;
// The caller may let go before the program's end is heard here: the real one reads that afterwards.
let [over, freed] = [false, false];
const freedMark = ${JSON.stringify(log)} + ".freed-" + process.pid;
const leave = (word) => { if (${job}) fs.writeFileSync(freedMark, ""); fs.writeSync(5, word + "\\n"); process.exit(0); };
let end = () => {};
const free = () => { freed = true; if (over) leave("released"); else end(); };
process.stdin.on("end", free).on("data", (part) => {
  if (told) return free();
  said += part;
  if (!said.includes("\\n")) return;
  told = true;
  const [program, prefix, cwd, environment, input, hold, window, script, tail] = said.split("\\n")[0].split(" ").map((word) => Buffer.from(word, "base64").toString());
  const line = script ? prefix + '"' + script + '"' + tail : prefix;
  fs.appendFileSync(${JSON.stringify(log)}, JSON.stringify({ program, line, hold, window, input, script }) + "\\n");
  const env = Object.fromEntries(environment.split("\\0").filter(Boolean).map((entry) => [entry.slice(0, entry.indexOf("=")), entry.slice(entry.indexOf("=") + 1)]));
  const stdio = [input === "given" ? 6 : "ignore", 3, 4];
  fs.writeSync(5, "starting\\n");
  const held = ${job} && hold === "tree";
  const child = require("child_process").spawn(program, script ? [line] : line.split(" ").slice(1), { cwd, env, stdio, detached: held });
  if (held && child.pid) {
    const end = "process.stdin.resume().on('end', () => { if (!require('fs').existsSync(process.argv[1])) try { process.kill(-process.argv[2], 'SIGKILL'); } catch {} })";
    require("child_process").spawn(process.execPath, ["-e", end, freedMark, String(child.pid)], { stdio: ["pipe", "ignore", "ignore"], detached: true });
  }
  for (const which of new Set(stdio)) if (which !== "ignore") fs.closeSync(which);
  if (hold === "server") end = () => child.kill("SIGKILL");
  child.on("error", () => leave("failed 2"));
  child.on("spawn", () => { fs.writeSync(5, "started " + child.pid + "\\n"); if (hold === "free" && !script) leave("released"); });
  child.on("exit", (code) => { fs.writeSync(5, "exit " + code + "\\n"); over = true; if (freed) leave("released"); });
});
`, { mode: 0o755 });
  return { root: `/${root}`, told: () => (fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim().split("\n").map((line) => JSON.parse(line) as Told) : []) };
}

/** Puts the fixture under a symlinked ancestor on Linux, like a symlinked TMPDIR. */
export function shellFixtureDirectory(dir: string): string {
  if (process.platform !== "linux") return dir;
  const target = path.join(dir, "temp-target");
  const alias = path.join(dir, "temp-alias");
  fs.mkdirSync(path.join(target, "shell"), { recursive: true });
  fs.symlinkSync(target, alias, "dir");
  return path.join(alias, "shell");
}

/**
 * `source` (JavaScript for Node) behind the script `name`.cmd, and a ComSpec that names no shell in full. On
 * Windows the system's own shell runs it. On Linux and macOS `within` stands the platform in, and the system's
 * folder with a shell that runs `source` for that script only: a start through any other shell finds none.
 */
export function shellStandIn(dir: string, name: string, source: string): { script: string; env: NodeJS.ProcessEnv; within: <T>(run: () => T) => T } {
  // The fake Windows holder applies the real launch checks to POSIX paths, where TMPDIR can be a symlink.
  const fixture = WINDOWS ? dir : fs.realpathSync.native(dir);
  const script = WINDOWS ? nodeScript(fixture, name, source) : `/${path.join(fixture, `${name}.cmd`)}`;
  const root = path.join(fixture, "Windows");
  if (!WINDOWS) {
    runningHolder(fixture);
    fs.writeFileSync(script, "");
    fs.writeFileSync(`${root}\\System32\\cmd.exe`, `#!${process.execPath}\nif (process.argv.at(-1).includes(${JSON.stringify(script)})) {\n${source}}\n`, { mode: 0o755 });
  }
  const set: Record<string, string> = { ComSpec: "bin\\cmd.exe", comspec: "bin\\cmd.exe", ...(WINDOWS ? {} : { SystemRoot: `/${root}` }) };
  return {
    script,
    env: { ...process.env },
    within: (run) => {
      const real = Object.getOwnPropertyDescriptor(process, "platform")!;
      const saved = Object.keys(set).map((key) => [key, process.env[key]] as const);
      Object.assign(process.env, set);
      Object.defineProperty(process, "platform", { ...real, value: "win32" });
      try {
        return run();
      } finally {
        Object.defineProperty(process, "platform", real);
        for (const [key, value] of saved) {
          if (value === undefined) delete process.env[key];
          else process.env[key] = value;
        }
      }
    },
  };
}

/**
 * What cmd.exe makes of a command line, by its documented rules: the line ends at a line break, `%NAME%` is replaced
 * wherever it stands, `%cd:~,%` stands for
 * nothing only with command extensions on, and `& | < > ^` work outside quotes, where a quote only switches between the two.
 */
export function throughCmd(line: string, extensions: boolean): string {
  // The empty part of `%cd%` is a way of writing that cmd.exe knows with its command extensions on only.
  const variables: Record<string, string> = { OS: "Windows_NT", ...(extensions ? { "cd:~,": "" } : {}) };
  let read = "";
  const first = line.split(/[\r\n]/)[0];
  for (let i = 0; i < first.length; i++) {
    const end = first[i] === "%" ? first.indexOf("%", i + 1) : -1;
    const value = end > i ? variables[first.slice(i + 1, end)] : undefined;
    read += value ?? first[i];
    if (value !== undefined) i = end;
  }
  let quoted = false;
  for (const char of read) {
    if (char === '"') quoted = !quoted;
    else if (!quoted && "&|<>^".includes(char)) throw new Error(`cmd.exe acts on ${char} in ${read}`);
  }
  return read;
}

/**
 * The arguments a Windows program reads in a command line, by the documented rules of its C runtime: 2n backslashes
 * before a quote are n and the quote opens or closes, 2n+1 are n and a quote; `""` between quotes is one quote.
 */
export function programArguments(line: string): string[] {
  const args: string[] = [];
  let i = 0;
  for (;;) {
    while (line[i] === " " || line[i] === "\t") i++;
    if (i >= line.length) return args;
    let arg = "";
    let quoted = false;
    for (; i < line.length && (quoted || (line[i] !== " " && line[i] !== "\t")); i++) {
      let slashes = 0;
      while (line[i] === "\\") [slashes, i] = [slashes + 1, i + 1];
      if (line[i] !== '"') {
        arg += "\\".repeat(slashes);
        i--;
        if (!slashes) arg += line[++i];
        continue;
      }
      arg += "\\".repeat(Math.floor(slashes / 2));
      if (slashes % 2) arg += '"';
      else if (quoted && line[i + 1] === '"') [arg, i] = [`${arg}"`, i + 1];
      else quoted = !quoted;
    }
    args.push(arg);
  }
}

/**
 * The arguments the program behind a script is given where cmd.exe is started with `line`, on a computer whose own
 * setting has command extensions `ambient`: an `/e:on` or `/e:off` on the line decides instead of it.
 */
export function startedByCmd(line: string, ambient: boolean): string[] {
  const [, switches, command] = /^(?:"[^"]*"|\S+) ((?:\/\S+ )*?)\/c "(.*)"$/s.exec(line)!;
  const said = /\/e:(on|off) /i.exec(switches)?.[1].toLowerCase();
  return programArguments(throughCmd(command, said ? said === "on" : ambient)).slice(1);
}
