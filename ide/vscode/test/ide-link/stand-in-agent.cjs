// Stands in for the installed `ragon` in suite-diffs.cjs: a line of $CODEX_HOME/say.jsonl is what the agent writes
// next, and every line it gets is kept in $CODEX_HOME/heard.jsonl.
const fs = require("node:fs");
const path = require("node:path");
const readline = require("node:readline");

if (!process.argv.includes("app-server")) {
  console.log("{}");
} else {
  const [said, heard] = ["say.jsonl", "heard.jsonl"].map((name) => path.join(process.env.CODEX_HOME, name));
  let done = 0;
  setInterval(() => {
    const lines = fs.existsSync(said) ? fs.readFileSync(said, "utf8").split("\n").slice(0, -1) : [];
    for (; done < lines.length; done++) process.stdout.write(lines[done] + "\n");
  }, 20);
  readline.createInterface({ input: process.stdin }).on("line", (line) => {
    fs.appendFileSync(heard, line + "\n");
    const { id, method } = JSON.parse(line);
    if (method !== undefined && id !== undefined) process.stdout.write(JSON.stringify({ id, result: { data: [], nextCursor: null } }) + "\n");
  }).on("close", () => process.exit(0));
}
