// What the window learns of a primary and how it makes one this computer's own (primary.ts), through a
// stand-in launcher that writes down its arguments, its standard input and its language.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { lookPrimary, primaryMessage, takePrimary } from "./primary";
import { nodeScript } from "./test-ragon";

const certificate = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const LOOK = { name: "studio", id: "node-2", certificate, fingerprint: "BA78-16BF-8F01-CFEA-4141", accounts: true, passwordLogin: true, setup: false, current: { name: "office", id: "n1" }, error: null };
/** Without a language of its own, as an app from the desktop starts. */
const plain: NodeJS.ProcessEnv = { ...process.env, LC_ALL: "", LC_MESSAGES: "", LANG: "" };
// The build of the Mac app names its own launcher in RAGON_BIN; "no ragon here" is the test's to say.
beforeEach(() => void vi.stubEnv("RAGON_BIN", undefined));
afterEach(() => void vi.unstubAllEnvs());
const homes: string[] = [];
afterEach(() => { for (const home of homes.splice(0)) fs.rmSync(home, { recursive: true, force: true }); });

/** A `ragon` that prints `answer`, or fails with `fails` on stderr, and what each run was given. */
function launcher(answer: unknown, fails?: string) {
  const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-primary-")));
  homes.push(home);
  const log = path.join(home, "runs.jsonl");
  const ragon = nodeScript(home, "ragon", `const input = require("fs").readFileSync(0, "utf8");
require("fs").appendFileSync(${JSON.stringify(log)}, JSON.stringify({ args: process.argv.slice(2), input, lang: process.env.LANG }) + "\\n");
${fails === undefined ? `console.log("Note: a notice first"); console.log(${JSON.stringify(JSON.stringify(answer))});` : `console.error(${JSON.stringify(fails)}); process.exit(1);`}
`);
  const runs = () => (fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim().split("\n").map((line) => JSON.parse(line) as { args: string[]; input: string; lang: string }) : []);
  return { ragon, runs };
}

describe("what another primary is", () => {
  it("asks the launcher, which only reads, and says whose sign-in would go", async () => {
    const { ragon, runs } = launcher(LOOK);
    expect(await lookPrimary(ragon, "studio", "de-DE", undefined, plain)).toEqual({ name: "studio", id: "node-2", certificate, accounts: true, passwordLogin: true, setup: false, current: { name: "office", id: "n1" }, error: null });
    expect(runs()).toEqual([{ args: ["login", "--primary", "studio", "--look", "--json"], input: "", lang: "de.UTF-8" }]);
  });

  it.fails("passes on whether the primary is this computer (bug #5422)", async () => {
    expect(await lookPrimary(launcher({ ...LOOK, local: true }).ragon, "studio", "")).toMatchObject({ local: true });
  });

  it("keeps no certificate that is no SHA-256, and nothing of a primary that could not be asked", async () => {
    expect((await lookPrimary(launcher({ ...LOOK, certificate: "0f" }).ragon, "studio", "")).certificate).toBeNull();
    expect(await lookPrimary(launcher({ ...LOOK, error: "studio does not answer." }).ragon, "studio", "")).toMatchObject({ certificate: null, accounts: false, current: null, error: "studio does not answer." });
    expect((await lookPrimary(launcher(null, "WARNING: a warning\nError: no primary is called studio").ragon, "studio", "")).error).toBe("no primary is called studio");
  });

  it("names nobody's sign-in when ragon does not say which primary it is at", async () => {
    for (const current of [{ name: "office" }, { id: "n1" }, { name: "office", id: "--json" }]) {
      expect(await lookPrimary(launcher({ ...LOOK, current }).ragon, "studio", ""), JSON.stringify(current)).toMatchObject({ certificate: null, current: null, error: expect.stringContaining("signed in at") });
    }
  });

  it("always says why a primary could not be asked", async () => {
    for (const answer of [launcher({ ...LOOK, error: "" }), launcher(null, "")]) expect((await lookPrimary(answer.ragon, "studio", "")).error).toBeTruthy();
  });

  it("runs nothing for what is no name, or without a ragon", async () => {
    const { ragon, runs } = launcher(LOOK);
    for (const choice of ["192.0.2.7", "studio.local", "--reset", "https://studio", "a b", ""]) expect((await lookPrimary(ragon, choice, "")).error, choice).not.toBeNull();
    expect(runs()).toEqual([]);
    expect((await lookPrimary(null, "studio", "")).error).toContain("ragon is not installed");
  });
});

describe("making it this computer's primary", () => {
  const to = { choice: "studio", certificate, replaces: "n1" };
  const form = { mode: "signIn" as const, username: "ada", password: "fixture-only" };

  it("names the fingerprint that was shown, and hands the form over on standard input only", async () => {
    const { ragon, runs } = launcher({ ok: true, name: "studio", username: "ada", role: "user", unlinked: ["The Slack bridge"] });
    expect(await takePrimary(ragon, to, form, "en-US")).toEqual({ ok: true, username: "ada", role: "user", unlinked: ["The Slack bridge"] });
    const [run] = runs();
    expect(run.args).toEqual(["login", "--primary", "studio", "--fingerprint", certificate, "--replace", "--replaces", "n1", "--form-stdin", "--json"]);
    expect(JSON.parse(run.input)).toEqual(form);
    expect(run.args.join(" ")).not.toContain("fixture-only");
  });

  it("confirms one without a form, and says that a sign-in goes only when the user was told so", async () => {
    const { ragon, runs } = launcher({ ok: true, name: "studio", username: null, role: null, unlinked: [] });
    expect(await takePrimary(ragon, { ...to, replaces: null }, null, "")).toEqual({ ok: true, username: null, role: null, unlinked: [] });
    expect(runs()[0]).toMatchObject({ args: ["login", "--primary", "studio", "--fingerprint", certificate, "--json"], input: "" });
  });

  it("gives a refusal back with its code, and a failed run in the launcher's words without the password", async () => {
    expect(await takePrimary(launcher({ ok: false, code: -32001, message: "wrong" }).ragon, to, form, "")).toEqual({ ok: false, code: -32001, message: "wrong" });
    const failed = await takePrimary(launcher(null, "Error: this cluster's identity changed: sign in again").ragon, to, form, "");
    expect(failed).toEqual({ ok: false, code: null, message: "this cluster's identity changed: sign in again" });
  });

  it("runs nothing for a fingerprint or a name that is none", async () => {
    const { ragon, runs } = launcher({ ok: true });
    for (const bad of [{ ...to, certificate: "--replace" }, { ...to, certificate: certificate.toUpperCase() }, { ...to, choice: "192.0.2.7" }, { ...to, replaces: "--json" }, { ...to, replaces: "" }]) expect((await takePrimary(ragon, bad, form, "")).ok).toBe(false);
    expect((await takePrimary(null, to, form, "")).ok).toBe(false);
    expect(runs()).toEqual([]);
  });

  it("carries each of the window's messages to its own command", async () => {
    const { ragon, runs } = launcher({ ok: true, username: "ada", role: null, unlinked: [] });
    const at = { choice: "studio", certificate };
    await primaryMessage({ type: "account/usePrimary", ...at, replace: "no" }, ragon, "");
    await primaryMessage({ type: "account/signInAt", ...at, replace: "n1", mode: "create", username: "ada", password: "" }, ragon, "");
    await primaryMessage({ type: "account/replacePasswordAt", ...at, replace: "n1", username: "ada", password: "one-time", newPassword: "fixture-next" }, ragon, "");
    expect(runs().map((run) => [run.args.includes("--replace"), run.args.includes("--form-stdin"), run.input === "" ? null : JSON.parse(run.input)])).toEqual([
      [false, false, null],
      [true, true, { mode: "create", username: "ada", password: "" }],
      [true, true, { mode: "signIn", username: "ada", password: "one-time", newPassword: "fixture-next" }],
    ]);
  });
});
