// Stand-ins for `ragon` in the main process's tests: a Node script, made runnable the way the
// platform runs things: with a shebang and the executable bit on Linux and macOS, through a `.cmd`
// next to it on Windows (which has neither). Not a test itself.

import fs from "node:fs";
import path from "node:path";

/** Writes `source` (JavaScript for Node) as the runnable `name` in `dir`; returns what to run. */
export function nodeScript(dir: string, name: string, source: string): string {
  if (process.platform === "win32") {
    fs.writeFileSync(path.join(dir, `${name}.js`), source);
    const runner = path.join(dir, `${name}.cmd`);
    fs.writeFileSync(runner, `@"${process.execPath}" "%~dp0${name}.js" %*\r\n`);
    return runner;
  }
  const file = path.join(dir, name);
  fs.writeFileSync(file, `#!/usr/bin/env node\n${source}`);
  fs.chmodSync(file, 0o755);
  return file;
}

/**
 * Linux and macOS, with the platform stood in as Windows: a stand-in for the PowerShell that holds a call
 * (shared/leader.ts). It says `says`, as far as the real one had come when it was lost, and runs no program:
 * `prints` is what that had printed. A command line that has `well.when` in it ends well, with its own answer.
 * Returns the `SystemRoot` under which it is found, and which command lines it was given to start.
 */
export function holderStandIn(dir: string, told: { says: string; prints?: string; errors?: string; stays?: boolean; well?: { when: string; prints: string } }): { root: string; started: () => string[] } {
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
  const line = Buffer.from(said.split(" ")[1], "base64").toString();
  const well = told.well && line.includes(told.well.when);
  const says = well ? "starting\\nstarted\\nexit 0\\nreleased\\n" : told.says;
  if (says.startsWith("starting")) fs.appendFileSync(${JSON.stringify(log)}, line + "\\n");
  if (well || told.prints) fs.writeSync(3, well ? told.well.prints : told.prints);
  if (!well && told.errors) fs.writeSync(4, told.errors);
  if (says) fs.writeSync(5, says);
  if (well || !told.stays) process.exit(0);
});
`, { mode: 0o755 });
  return { root, started: () => (fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim().split("\n") : []) };
}
