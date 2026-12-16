// node --test scripts/ask_conformance_drive.test.mjs
// The driver changes state, so it must refuse any node that was not seeded for the run.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";
import { act, record } from "./ask_conformance_drive.mjs";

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

// A stand-in for the confirmation dialog: what was filled and pressed, and whether it is disabled.
function dialog(disabled) {
  const done = [];
  const control = name => ({
    fill: async value => { done.push(["fill", name, value]); },
    press: async key => { done.push(["press", name, key]); },
    click: async () => { done.push(["click", name]); },
    count: async () => 1,
    isDisabled: async () => disabled,
  });
  return { done, getByTestId: control };
}

for (const typed of [true, false]) {
  for (const disabled of [true, false]) {
    test(`no_step_up reports a ${disabled ? "disabled" : "enabled"} confirm, typed field ${typed}`, async () => {
      const page = dialog(disabled);
      const seen = {};
      await act(page, "no_step_up", { typed, phrase: "bravo", step_up: true }, seen, "secret");
      assert.deepEqual(seen.no_step_up, { refused: disabled });
      assert.ok(page.done.some(([what]) => what === "press"), "a submission is attempted");
      assert.ok(!page.done.some(([, name, value]) => name === "ask-step-up" && value === "secret"));
    });
  }
}

test("the review's target is held from the moment the answer arrives, however slow its body", async () => {
  const handlers = {};
  const { targets } = record({ on: (event, handler) => { handlers[event] = handler; } });
  handlers.response({
    url: () => "https://node.invalid/api/admin/v1/assistant/reviews",
    ok: () => true,
    json: () => new Promise(done => setTimeout(() => done({ target: { id: "primary" } }), 20)),
  });
  assert.equal(targets.length, 1);
  assert.deepEqual(await Promise.all(targets), ["primary"]);
});
