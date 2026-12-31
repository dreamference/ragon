// Temporary: names the programs that run, and the files that are held, when a test folder cannot be removed.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const programs = () => execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command",
  "Get-CimInstance Win32_Process | Where-Object { $_.Name -match '^(ragon|codex|node|git|cmd|conhost|powershell|pwsh|sh|bash|electron)' } | Sort-Object CreationDate | ForEach-Object { '{0:HH:mm:ss.fff} pid={1} parent={2} {3} :: {4}' -f $_.CreationDate, $_.ProcessId, $_.ParentProcessId, $_.Name, $_.CommandLine }"],
{ encoding: "utf8", maxBuffer: 1 << 26 });

export function removeOrTell(dir: string, options: fs.RmOptions): void {
  const at = Date.now();
  const say = (text: string) => process.stdout.write(`PROOF ${path.basename(dir)} +${Date.now() - at} ms ${text}\n`);
  const windows = process.platform === "win32";
  if (windows) say(`before: ${new Date().toISOString()}\n${programs()}`);
  try {
    fs.rmSync(dir, options);
    if (windows) say("removed");
  } catch (error) {
    say(`NOT REMOVED ${String(error)}\n${programs()}`);
    for (const name of fs.existsSync(dir) ? fs.readdirSync(dir, { recursive: true, encoding: "utf8" }) : []) {
      const file = path.join(dir, name);
      try {
        if (fs.statSync(file).isDirectory()) say(`folder left: ${name}`);
        else {
          fs.renameSync(file, `${file}.moved`);
          say(`file left, free: ${name}`);
        }
      } catch (held) {
        say(`HELD: ${name} ${String(held)}`);
      }
    }
    for (let n = 0; n < 60 && fs.existsSync(dir); n++) {
      try { fs.rmSync(dir, { recursive: true, force: true, maxRetries: 0 }); say("free now"); } catch { Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 500); }
    }
    throw error;
  }
}
