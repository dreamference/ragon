// How long this machine takes to start a program, and to make a small Git checkout.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
const time = (name, n, body) => {
  const at = performance.now();
  for (let i = 0; i < n; i++) body(i);
  console.log(`${name}: ${((performance.now() - at) / n).toFixed(0)} ms each (${n})`);
};
const root = fs.mkdtempSync(path.join(os.tmpdir(), "speed-"));
const git = (cwd, ...args) => execFileSync("git", args, { cwd, encoding: "utf8" });
time("git --version", 20, () => git(root, "--version"));
time("node -e 0", 10, () => execFileSync(process.execPath, ["-e", "0"]));
time("cmd /c exit", 20, () => execFileSync("cmd.exe", ["/c", "exit"]));
time("git init, add and commit", 5, (i) => {
  const dir = path.join(root, `r${i}`);
  fs.mkdirSync(dir);
  git(dir, "init", "-q");
  fs.writeFileSync(path.join(dir, "a"), "a");
  git(dir, "add", ".");
  git(dir, "-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "a");
});
time("git clone --no-local", 5, (i) => git(root, "clone", "-q", "--no-local", "r0", `c${i}`));
time("git status", 10, () => git(path.join(root, "r0"), "status", "--porcelain"));
time("write 100 small files", 3, (i) => { for (let n = 0; n < 100; n++) fs.writeFileSync(path.join(root, `f${i}-${n}`), "x"); });
fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
