// Every state file Desktop writes leaves its old or its new content after a power loss (#6353).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import type { BrowserWindow } from "electron";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ApprovalPolicies } from "./approval-policies";
import { localAutomationsRequest } from "./automations";
import { writeEnvironment } from "./environments";
import { recordFlushes } from "./flush-record.testkit";
import { readPersonal, writePersonal } from "./insights";
import { listMemoryFiles, writeMemoryFile } from "./memoryfiles";
import { saveInstallKind, installKindFile } from "./nodes";
import { Prefs } from "./prefs";
import { enableRecall, writeRecall } from "./recall";
import { track } from "./window-state";

vi.mock("electron", () => ({
  screen: {
    getPrimaryDisplay: () => ({ workArea: { x: 0, y: 0, width: 1920, height: 1080 } }),
    getDisplayMatching: () => ({ workArea: { x: 0, y: 0, width: 1920, height: 1080 } }),
  },
}));

const THREAD = "0199a5d2-1111-7222-8333-444455556666";
const scratch: string[] = [];
const folder = () => {
  const made = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-durable-"));
  scratch.push(made);
  return made;
};
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  for (const made of scratch.splice(0)) fs.rmSync(made, { recursive: true, force: true });
});

/** The files of `made` that end in `ending`, at any depth. */
const written = (made: string, ending: string) =>
  (fs.readdirSync(made, { recursive: true }) as string[]).filter((each) => each.endsWith(ending)).map((each) => path.join(made, each));

const personal = (home: string, text: string) => writePersonal(home, text, readPersonal(home).version);

/** Policies that hold one chat's, and the change that saves them. */
function policies(home: string) {
  const held = new ApprovalPolicies(home);
  held.incoming({ id: 1, result: { thread: { id: "t1" }, approvalPolicy: "never" } });
  return { file: path.join(home, "desktop-approval-policies.json"), save: () => held.outgoing(2, "turn/start", { threadId: "t1" }, true) };
}

/** Moves the window whose place is kept in `file`, and waits until it is saved. */
function moveWindow(file: string): void {
  vi.useFakeTimers();
  const listeners = new Map<string, () => void>();
  const window = {
    setBounds: () => {}, maximize: () => {}, isDestroyed: () => false, isMaximized: () => false,
    getNormalBounds: () => ({ x: 1, y: 2, width: 800, height: 600 }),
    on: (event: string, listener: () => void) => listeners.set(event, listener),
  } as unknown as BrowserWindow;
  track(window, file, { width: 400, height: 300 });
  listeners.get("move")!();
  vi.advanceTimersByTime(1000);
}

describe("a state file is on the disk before it takes its name, and then its name is (#6353)", () => {
  it("preferences", () => {
    const home = folder();
    const watch = recordFlushes();
    new Prefs(home).write({ followUp: "queue" });
    watch.expectDurable(written(home, ".json")[0]);
  });

  it("the personal instructions", () => {
    const home = folder();
    const watch = recordFlushes();
    personal(home, "Answer in British English.\n");
    watch.expectDurable(path.join(home, "AGENTS.md"));
  });

  it.each([false, true])("a memory file (compared with the one shown: %s)", async (compared) => {
    const home = folder();
    const file = path.join(home, "memories", "MEMORY.md");
    fs.mkdirSync(path.dirname(file));
    fs.writeFileSync(file, "old\n");
    const [shown] = await listMemoryFiles(home);
    const watch = recordFlushes();
    await writeMemoryFile(home, "MEMORY.md", "new\n", compared ? shown.version : undefined);
    watch.expectDurable(file);
  });

  it("a project's environment", async () => {
    const project = folder();
    const watch = recordFlushes();
    await writeEnvironment(project, { name: "Default", setup: "true" });
    watch.expectDurable(written(project, ".toml")[0]);
  });

  it("the approval policies", () => {
    const { file, save } = policies(folder());
    const watch = recordFlushes();
    save();
    watch.expectDurable(file);
  });

  it("an automation", () => {
    const home = folder();
    const codexHome = path.join(home, ".ragon");
    fs.mkdirSync(codexHome);
    const watch = recordFlushes();
    localAutomationsRequest(codexHome, home, "POST", "/api/automations",
      { kind: "cron", name: "Daily", prompt: "Report.", status: "PAUSED", rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", cwds: [home] });
    watch.expectDurable(written(codexHome, "automation.toml")[0]);
    watch.expectDurable(written(codexHome, "ragon.toml")[0]);
  });

  it.each(["SKILL.md", `${THREAD}.md`, "index.json"])("the kept questions' %s", (name) => {
    const home = folder();
    const watch = recordFlushes();
    enableRecall(home);
    writeRecall(home, THREAD, 1, "# A question\n");
    watch.expectDurable(written(home, name)[0]);
  });

  it("where a window was", () => {
    const file = path.join(folder(), "window.json");
    const watch = recordFlushes();
    moveWindow(file);
    watch.expectDurable(file);
  });

  it("the kind of install", () => {
    const home = folder();
    const watch = recordFlushes();
    saveInstallKind(home, "join");
    watch.expectDurable(installKindFile(home));
  });
});

describe("a folder made for a state file is on the disk with it (#6353)", () => {
  it("preferences", () => {
    const file = path.join(folder(), "new", "home", "prefs.json");
    const watch = recordFlushes();
    new Prefs(path.dirname(file)).write({ followUp: "queue" });
    watch.expectFoldersDurable(written(path.dirname(file), ".json")[0]);
  });

  it("the personal instructions", () => {
    const home = path.join(folder(), "new", "home");
    const watch = recordFlushes();
    personal(home, "Answer in British English.\n");
    watch.expectFoldersDurable(path.join(home, "AGENTS.md"));
  });

  it("a project's environment", async () => {
    const project = folder();
    const watch = recordFlushes();
    await writeEnvironment(project, { name: "Default", setup: "true" });
    watch.expectFoldersDurable(written(project, ".toml")[0]);
  });

  it.each(["automation.toml", "ragon.toml"])("an automation's %s", (name) => {
    const home = folder();
    const codexHome = path.join(home, ".ragon");
    fs.mkdirSync(codexHome);
    const watch = recordFlushes();
    localAutomationsRequest(codexHome, home, "POST", "/api/automations",
      { kind: "cron", name: "Daily", prompt: "Report.", status: "PAUSED", rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", cwds: [home] });
    watch.expectFoldersDurable(written(codexHome, name)[0]);
  });

  it.each(["SKILL.md", `${THREAD}.md`])("the kept questions' %s", (name) => {
    const home = folder();
    const watch = recordFlushes();
    enableRecall(home);
    writeRecall(home, THREAD, 1, "# A question\n");
    watch.expectFoldersDurable(written(home, name)[0]);
  });

  it("where a window was", () => {
    const file = path.join(folder(), "new", "window.json");
    const watch = recordFlushes();
    moveWindow(file);
    watch.expectFoldersDurable(file);
  });

  it("the kind of install", () => {
    const home = folder();
    const watch = recordFlushes();
    saveInstallKind(home, "join");
    watch.expectFoldersDurable(installKindFile(home));
  });
});

/** Each writer's save in `home`, which another app made, and the file it leaves. */
const SAVES: Record<string, (home: string) => unknown> = {
  "prefs.json": (home) => new Prefs(home).write({ followUp: "queue" }),
  "AGENTS.md": (home) => personal(home, "Answer in British English.\n"),
  "automation.toml": (home) => localAutomationsRequest(home, path.dirname(home), "POST", "/api/automations",
    { kind: "cron", name: "Daily", prompt: "Report.", status: "PAUSED", rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", cwds: [home] }),
  "SKILL.md": enableRecall,
  "window.json": (home) => moveWindow(path.join(home, "window.json")),
  "desktop-approval-policies.json": (home) => policies(home).save(),
  "MEMORY.md": async (home) => {
    fs.mkdirSync(path.join(home, "memories"));
    fs.writeFileSync(path.join(home, "memories", "MEMORY.md"), "old\n");
    await writeMemoryFile(home, "MEMORY.md", "new\n");
  },
};

describe("a folder that was there is on the disk with the state file too (#6353)", () => {
  it.each(Object.keys(SAVES))("%s: another app made the folders and did not sync them", async (name) => {
    const top = folder();
    const home = path.join(top, "new", "home");
    fs.mkdirSync(home, { recursive: true });
    const watch = recordFlushes();
    await SAVES[name](home);
    watch.expectWayDurable(written(home, name)[0], top);
  });

  it(`${THREAD}.md: the folder of the kept questions was made by another app`, () => {
    const home = folder();
    enableRecall(home);
    const watch = recordFlushes();
    writeRecall(home, THREAD, 1, "# A question\n");
    watch.expectWayDurable(written(home, `${THREAD}.md`)[0], home);
  });

  it("the kind of install: another app made the folders and did not sync them", () => {
    const home = folder();
    fs.mkdirSync(path.dirname(installKindFile(home)), { recursive: true });
    const watch = recordFlushes();
    saveInstallKind(home, "join");
    watch.expectWayDurable(installKindFile(home), home);
  });

  it("preferences: a save that failed on a folder above leaves that folder to the next save", () => {
    const top = folder();
    const home = path.join(top, "new", "home");
    const sync = fs.fsyncSync.bind(fs);
    const fault = vi.spyOn(fs, "fsyncSync").mockImplementation((descriptor) => {
      if (fs.fstatSync(descriptor).isDirectory()) throw Object.assign(new Error("i/o error"), { code: "EIO" });
      sync(descriptor);
    });
    expect(() => new Prefs(home).write({ followUp: "queue" })).toThrow("i/o error");
    expect(written(home, ".json")).toEqual([]);
    fault.mockRestore();
    const watch = recordFlushes();
    new Prefs(home).write({ followUp: "queue" });
    watch.expectWayDurable(written(home, ".json")[0], top);
  });
});

describe("a state file is staged for its writer alone (#6353)", () => {
  it.skipIf(process.platform === "win32").each([null, 0o600, 0o640])("the personal instructions keep their access (mode before: %s)", (mode) => {
    const home = folder();
    const file = path.join(home, "AGENTS.md");
    if (mode !== null) {
      fs.writeFileSync(file, "old");
      fs.chmodSync(file, mode);
    }
    const umask = process.umask(0o022);
    try {
      personal(home, "new");
    } finally {
      process.umask(umask);
    }
    expect(fs.statSync(file).mode & 0o777).toBe(mode ?? 0o600);
  });

  it.each(["the question index", "the approval policies"])("%s: another writer's staging file is left alone", (which) => {
    const home = folder();
    enableRecall(home);
    writeRecall(home, THREAD, 1, "first");
    const held = policies(home);
    const file = which === "the approval policies" ? held.file : written(home, "index.json")[0];
    fs.writeFileSync(`${file}.tmp`, "another writer's");
    held.save();
    writeRecall(home, THREAD, 2, "second");
    expect(fs.existsSync(`${file}.tmp`) && fs.readFileSync(`${file}.tmp`, "utf8")).toBe("another writer's");
  });

  it.each(["preferences", "approval policies", "question index"])("%s: a refused replacement leaves nothing behind", (which) => {
    const home = folder();
    enableRecall(home);
    const held = policies(home);
    const before = written(home, "").sort();
    vi.spyOn(fs, "renameSync").mockImplementation(() => {
      throw new Error("refused");
    });
    try {
      if (which === "preferences") new Prefs(home).write({ followUp: "queue" });
      else if (which === "approval policies") held.save();
      else writeRecall(home, THREAD, 1, "first");
    } catch (error) {
      if ((error as Error).message !== "refused") throw error;
    }
    const left = written(home, "").filter((file) => !before.includes(file) && fs.statSync(file).isFile() && !file.endsWith(`${THREAD}.md`));
    expect(left).toEqual([]);
  });
});
