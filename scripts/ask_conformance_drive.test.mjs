// node --test scripts/ask_conformance_drive.test.mjs
// The driver changes state, so it must refuse any node that was not seeded for the run.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";

const driver = fileURLToPath(new URL("./ask_conformance_drive.mjs", import.meta.url));

for (const names of [["studio"], ["askconf-a", "attic"], []]) {
  test(`refuses a node list of ${JSON.stringify(names)}`, async () => {
    const server = createServer((request, response) => {
      response.end(JSON.stringify({ items: names.map(name => ({ name })) }));
    });
    await new Promise(listening => server.listen(0, "127.0.0.1", listening));
    const url = `http://127.0.0.1:${server.address().port}`;
    const child = spawn(process.execPath, [driver, "--modules", "absent", "--url", url], { stdio: ["ignore", "ignore", "pipe"] });
    let errors = "";
    child.stderr.on("data", chunk => { errors += chunk; });
    const code = await new Promise(done => child.on("close", done));
    server.close();
    assert.equal(code, 2);
    assert.match(errors, /refusing to run/);
  });
}
