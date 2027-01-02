// One sign-in, of one primary: what counts as signed in, and which certificate proves that primary.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { authorityAt, boundPrimary, storedSignIn } from "./stored-sign-in";
import { sha256Of, testToken, writeSignIn } from "./test-sign-in";

const PRIMARY = "primary";
const pem = (body: string) => `-----BEGIN CERTIFICATE-----\n${body}\n-----END CERTIFICATE-----\n`;
const CLUSTER = pem("AAAA"), MACHINE = pem("BBBB");
let home: string;
beforeEach(() => {
  home = fs.mkdtempSync(path.join(os.tmpdir(), "stored-sign-in-"));
  writeSignIn(home, { primary: PRIMARY, authority: CLUSTER, machine: MACHINE, accessToken: "access" });
});
afterEach(() => fs.rmSync(home, { recursive: true, force: true }));

const read = (file: string) => JSON.parse(fs.readFileSync(path.join(home, file), "utf8"));
const change = (file: string, fields: object) => fs.writeFileSync(path.join(home, file), JSON.stringify({ ...read(file), ...fields }));
const bound = { id: PRIMARY, authority: sha256Of(CLUSTER), machine: sha256Of(MACHINE) };

describe("the stored sign-in", () => {
  it("is the account or the key of the primary in the record", () => {
    expect(storedSignIn(home)).toEqual({ primary: bound, bearer: "access", subject: "account" });
    writeSignIn(home, { primary: PRIMARY, authority: CLUSTER, key: "sk-ragon-key" });
    expect(storedSignIn(home)).toEqual({ primary: { ...bound, machine: null }, bearer: "sk-ragon-key", subject: null });
    expect(storedSignIn(null)).toBeNull();
  });

  const token = (org: unknown, sub: unknown = "account") => testToken({ sub, "https://ragon.dev/auth": { org } });
  it.each<[string, () => void]>([
    ["no record", () => fs.rmSync(path.join(home, "primary.json"))],
    ["a damaged record", () => fs.writeFileSync(path.join(home, "primary.json"), "{")],
    ["a record that is a list", () => fs.writeFileSync(path.join(home, "primary.json"), "[]")],
    ["a record without an authority", () => change("primary.json", { authority_sha256: "" })],
    ["a record with a path for an id", () => change("primary.json", { primary_id: "../x" })],
    ["a record of a signed-out computer", () => change("primary.json", { kind: null })],
    ["a record of a key", () => change("primary.json", { kind: "key", key_mark: "00" })],
    ["no sign-in", () => fs.rmSync(path.join(home, "auth.json"))],
    ["a damaged sign-in", () => fs.writeFileSync(path.join(home, "auth.json"), "{")],
    ["the file of an older release", () => fs.writeFileSync(path.join(home, "auth.json"), JSON.stringify({
      version: 2, active: PRIMARY, entries: { [PRIMARY]: read("auth.json") },
    }))],
    ["a version beside the tokens", () => change("auth.json", { version: 2 })],
    ["a key beside the tokens", () => change("auth.json", { OPENAI_API_KEY: "sk-ragon-key" })],
    ["another maker's sign-in", () => change("auth.json", { personal_access_token: "x" })],
    ["another mode", () => change("auth.json", { auth_mode: "apikey" })],
    ["another primary's account", () => change("auth.json", { tokens: { ...read("auth.json").tokens, id_token: token("second") } })],
    ["an account of nobody", () => change("auth.json", { tokens: { ...read("auth.json").tokens, id_token: token(PRIMARY, "") } })],
    ["no access token", () => change("auth.json", { tokens: { ...read("auth.json").tokens, access_token: "" } })],
    ["another key than the record's", () => {
      writeSignIn(home, { primary: PRIMARY, authority: CLUSTER, key: "sk-ragon-key" });
      change("auth.json", { OPENAI_API_KEY: "sk-ragon-other" });
    }],
  ])("is signed out with %s", (_case, damage) => {
    expect(storedSignIn(home)).not.toBeNull();
    damage();
    expect(storedSignIn(home)).toBeNull();
  });

  it("names the primary of a computer that is signed out", () => {
    fs.rmSync(path.join(home, "auth.json"));
    expect(boundPrimary(home)).toEqual(bound);
    expect(boundPrimary(null)).toBeNull();
  });
});

describe("the authority the primary has to show", () => {
  const at = (url: string) => authorityAt(home, home, bound, new URL(url));
  it("is the confirmed one at its door and its machine's elsewhere, wherever each is kept", () => {
    expect([at("https://box.example"), at("https://box.example:8000"), at("https://box.example:3100")]).toEqual([CLUSTER, MACHINE, MACHINE]);
    const pins = path.join(home, "nodes", PRIMARY);
    fs.writeFileSync(path.join(pins, "ca.pem"), MACHINE);
    fs.writeFileSync(path.join(pins, "machine-ca.pem"), pem("CCCC"));
    expect([at("https://box.example"), at("https://box.example:8000")]).toEqual([null, MACHINE]);
    fs.mkdirSync(path.join(home, "authorities"));
    fs.writeFileSync(path.join(home, "authorities", `${bound.authority}.pem`), pem("CCCC") + CLUSTER);
    expect(at("https://box.example")).toBe(CLUSTER);
  });

  it("is never a file that holds another certificate, and this machine's own only on loopback", () => {
    fs.rmSync(path.join(home, "nodes"), { recursive: true });
    const tls = path.join(home, ".local", "share", "dreamference", "tls");
    fs.mkdirSync(tls, { recursive: true });
    fs.writeFileSync(path.join(tls, "ca.pem"), MACHINE);
    expect([at("https://box.example:8000"), at("https://127.0.0.1:8000"), at("https://localhost:3100"), at("https://[::1]:8000")]).toEqual([null, MACHINE, MACHINE, MACHINE]);
    fs.writeFileSync(path.join(tls, "ca.pem"), CLUSTER);
    expect(at("https://127.0.0.1:8000")).toBeNull();
  });
});

describe("homes written by 0.9.12", () => {
  const fixtures = new URL("../../../ragon-rs/primary-store/tests/fixtures/", import.meta.url);
  it.each([
    ["0.9.12-account", "fixture-account", true],
    ["0.9.12-key", null, false],
  ] as const)("reads the bound account or key from %s", (fixture, subject, account) => {
    const folder = new URL(`${fixture}/`, fixtures);
    fs.copyFileSync(new URL("auth.json", folder), path.join(home, "auth.json"));
    fs.copyFileSync(new URL("primary.json", folder), path.join(home, "primary.json"));
    const stored = storedSignIn(home);
    expect(stored?.primary.id).toBe("primary");
    expect(stored?.subject).toBe(subject);
    expect(stored?.bearer === (account ? "fixture-bearer" : "fixture-key")).toBe(true);
  });
});
