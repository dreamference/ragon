// The window's preferences file: defaults, a refused key or value, and a write that keeps the rest.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { Prefs, SCHEMA, invalid, withDefaults } from "./prefs";

const scratch = () => fs.mkdtempSync(path.join(os.tmpdir(), "ragon-prefs-"));

describe("the window's preferences", () => {
  it("start from the schema's defaults", () => {
    const prefs = new Prefs(scratch());
    expect(prefs.read()).toEqual(Object.fromEntries(Object.entries(SCHEMA).map(([key, spec]) => [key, spec.default])));
    expect(prefs.read().enterBehaviour).toBe("enter");
    expect(prefs.read().followUp).toBe("steer");
  });

  it("bug #5842: migrates_legacy_completed_checklist", () => {
    const folder = scratch();
    const file = path.join(folder, "prefs.json");
    const prefs = new Prefs(folder);
    try {
      fs.writeFileSync(file, JSON.stringify({ gettingStarted: "collapsed" }));
      expect(prefs.read().firstStepsHidden).toBe(false);
      fs.writeFileSync(file, JSON.stringify({ gettingStarted: "done", firstStepsHidden: false }));
      expect(prefs.read().firstStepsHidden).toBe(false);
      fs.writeFileSync(file, JSON.stringify({ gettingStarted: "done", firstStepsHidden: true }));
      expect(prefs.read().firstStepsHidden).toBe(true);
      fs.writeFileSync(file, JSON.stringify({ gettingStarted: "done", followUp: "queue" }));
      expect(prefs.read()).toMatchObject({ firstStepsHidden: true, followUp: "queue" });
      prefs.write({ enterBehaviour: "multiline" });
      expect(JSON.parse(fs.readFileSync(file, "utf8"))).toMatchObject({ firstStepsHidden: true, followUp: "queue" });
    } finally {
      fs.rmSync(folder, { recursive: true, force: true });
    }
  });

  it("write some keys and keep the others, in a file only the user reads", () => {
    const folder = scratch();
    const prefs = new Prefs(folder);
    prefs.write({ followUp: "queue" });
    prefs.write({ recentModels: ["qwen3.8-27b"] });
    expect(prefs.read()).toMatchObject({ followUp: "queue", recentModels: ["qwen3.8-27b"], enterBehaviour: "enter" });
    if (process.platform !== "win32") expect(fs.statSync(path.join(folder, "prefs.json")).mode & 0o777).toBe(0o600);
  });

  it("refuse a key the schema does not have, or a value of the wrong shape, and write nothing", () => {
    const prefs = new Prefs(scratch());
    expect(() => prefs.write({ followUp: "queue", ghost: 1 })).toThrow("there is no preference named ghost");
    expect(() => prefs.write({ followUp: "later" })).toThrow("followUp must be one of steer, queue");
    expect(() => prefs.write({ recentModels: [1] })).toThrow("recentModels must be a list of strings");
    expect(() => prefs.write("followUp=queue")).toThrow("preferences must be an object");
    expect(prefs.read().followUp).toBe("steer");
    expect(invalid("__proto__", {})).toBe("there is no preference named __proto__");
  });

  it("ignore a damaged or hand-edited file's bad entries", () => {
    const folder = scratch();
    fs.writeFileSync(path.join(folder, "prefs.json"), JSON.stringify({ followUp: "queue", enterBehaviour: 3, extra: true }));
    expect(new Prefs(folder).read()).toMatchObject({ followUp: "queue", enterBehaviour: "enter" });
    fs.writeFileSync(path.join(folder, "prefs.json"), "{not json");
    expect(new Prefs(folder).read().followUp).toBe("steer");
    expect(withDefaults([1, 2]).followUp).toBe("steer");
  });

  it("offer the shell-prompt Deny by default, and not when the file or its value cannot be read", () => {
    const folder = scratch();
    const prefs = new Prefs(folder);
    expect(prefs.read().shellApprovalDeny).toBe(true);
    const file = path.join(folder, "prefs.json");
    for (const text of ["{not json", "null", "[]", '{"shellApprovalDeny":"yes"}', '{"shellApprovalDeny":null}', '{"shellApprovalDeny":false}']) {
      fs.writeFileSync(file, text);
      expect(prefs.read().shellApprovalDeny, text).toBe(false);
    }
    fs.writeFileSync(file, Buffer.from('{"followUp":"caf\u00e9"}', "latin1"));
    expect(prefs.read().shellApprovalDeny, "not UTF-8").toBe(false);
    fs.writeFileSync(file, '{"followUp":"queue"}');
    expect(prefs.read().shellApprovalDeny).toBe(true);
    fs.rmSync(file);
    fs.mkdirSync(file);
    expect(prefs.read().shellApprovalDeny).toBe(false);
  });

  it("#6346 keeps a copy of damaged preferences before saving", () => {
    const folder = scratch();
    const damaged = "{not JSON";
    fs.writeFileSync(path.join(folder, "prefs.json"), damaged);
    const prefs = new Prefs(folder);
    expect(prefs.write({ followUp: "queue" }).followUp).toBe("queue");
    expect(prefs.read().followUp).toBe("queue");
    const backups = fs.readdirSync(folder).filter((name) => name !== "prefs.json");
    expect(backups.map((name) => fs.readFileSync(path.join(folder, name), "utf8"))).toEqual([damaged]);
  });

  it("keep every readable setting of a file that is not UTF-8, across the next save", () => {
    const folder = scratch();
    const prefs = new Prefs(folder);
    const file = path.join(folder, "prefs.json");
    // One Latin-1 byte in the quoted editor path, as another program might leave it.
    const latin1 = (rest: string) => fs.writeFileSync(file, Buffer.from(`{"editor":"/caf\u00e9/editor","followUp":"queue"${rest}}`, "latin1"));
    latin1("");
    expect(prefs.read()).toMatchObject({ followUp: "queue", shellApprovalDeny: false });
    prefs.write({ enterBehaviour: "multiline" });
    expect(new Prefs(folder).read()).toMatchObject({ followUp: "queue", enterBehaviour: "multiline", shellApprovalDeny: false });
    // A Deny the person switched on is one of those settings; a wrong value for it is not.
    latin1(',"shellApprovalDeny":true');
    prefs.write({ enterBehaviour: "multiline" });
    expect(prefs.read()).toMatchObject({ followUp: "queue", shellApprovalDeny: true });
    latin1(',"shellApprovalDeny":"yes"');
    expect(prefs.read()).toMatchObject({ followUp: "queue", shellApprovalDeny: false });
  });
});
