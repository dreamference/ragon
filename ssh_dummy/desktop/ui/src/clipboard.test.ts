// Copying text: `navigator.clipboard.writeText` first, the hidden-textarea `execCommand("copy")`
// fallback behind it, exactly the stand-ins a plain-HTTP page offers (specs/DREAMFERENCE_RAGON_ASK.md §4.4).

import { describe, expect, it } from "vitest";

import { copyText, type ClipboardEnv } from "./clipboard";

type FakeArea = {
  value: string;
  style: Record<string, string>;
  setAttribute: (name: string, value: string) => void;
  select: () => void;
};

type FakeDoc = {
  createElement: (tag: string) => FakeArea;
  execCommand: (command: string) => boolean;
  body: { appendChild: (node: FakeArea) => void; removeChild: (node: FakeArea) => void };
};

function makeEnv(opts: {
  writeText?: (text: string) => Promise<void>;
  noClipboard?: boolean;
  execCommand?: (command: string) => boolean;
  noDocument?: boolean;
}) {
  const log: string[] = [];
  const area: FakeArea = {
    value: "",
    style: {},
    setAttribute: () => {},
    select: () => log.push(`select:${area.value}`),
  };
  const created: FakeArea[] = [];
  const appended: FakeArea[] = [];
  const removed: FakeArea[] = [];
  const doc: FakeDoc = {
    createElement: (tag: string) => {
      log.push(`createElement:${tag}`);
      created.push(area);
      return area;
    },
    execCommand: (command: string) => {
      log.push(`exec:${command}`);
      return opts.execCommand ? opts.execCommand(command) : true;
    },
    body: {
      appendChild: (node: FakeArea) => {
        log.push("append");
        appended.push(node);
      },
      removeChild: (node: FakeArea) => {
        log.push("remove");
        removed.push(node);
      },
    },
  };
  const navigator: ClipboardEnv["navigator"] = opts.noClipboard
    ? {}
    : opts.writeText
      ? { clipboard: { writeText: opts.writeText } }
      : {};
  const env: ClipboardEnv = { navigator, document: opts.noDocument ? undefined : doc } as unknown as ClipboardEnv;
  return { log, created, appended, removed, env };
}

describe("copyText", () => {
  it("succeeds via navigator.clipboard.writeText", async () => {
    const written: string[] = [];
    const { log, env } = makeEnv({ writeText: async (text) => void written.push(text) });
    await expect(copyText("hello", env)).resolves.toBe(true);
    expect(written).toEqual(["hello"]);
    expect(log).toEqual([]);
  });

  it("falls back to a hidden textarea + execCommand when writeText rejects", async () => {
    const calls: string[] = [];
    const { log, created, appended, removed, env } = makeEnv({
      writeText: async () => {
        calls.push("writeText");
        throw new Error("denied");
      },
    });
    await expect(copyText("the answer", env)).resolves.toBe(true);
    expect(calls).toEqual(["writeText"]);
    expect(log).toEqual(["createElement:textarea", "append", "select:the answer", "exec:copy", "remove"]);
    expect(created.length).toBe(1);
    expect(appended).toEqual(created);
    expect(removed).toEqual(created);
  });

  it("falls back to a hidden textarea + execCommand when navigator.clipboard is undefined", async () => {
    const { log, env } = makeEnv({ noClipboard: true });
    await expect(copyText("the answer", env)).resolves.toBe(true);
    expect(log).toEqual(["createElement:textarea", "append", "select:the answer", "exec:copy", "remove"]);
  });

  it("returns false, and still removes the textarea, when execCommand throws", async () => {
    const { log, created, removed, env } = makeEnv({
      execCommand: () => {
        throw new Error("not supported");
      },
    });
    await expect(copyText("x", env)).resolves.toBe(false);
    expect(log).toEqual(["createElement:textarea", "append", "select:x", "exec:copy", "remove"]);
    expect(removed).toEqual(created);
  });

  it("returns false, and still removes the textarea, when execCommand returns false", async () => {
    const { log, created, removed, env } = makeEnv({ execCommand: () => false });
    await expect(copyText("x", env)).resolves.toBe(false);
    expect(log).toEqual(["createElement:textarea", "append", "select:x", "exec:copy", "remove"]);
    expect(removed).toEqual(created);
  });

  it("returns false when document is absent", async () => {
    const written: string[] = [];
    const { env } = makeEnv({ noDocument: true, writeText: async (text) => void written.push(text) });
    await expect(copyText("x", env)).resolves.toBe(true);
    const { env: denied } = makeEnv({ noDocument: true, writeText: async () => {
      throw new Error("denied");
    } });
    await expect(copyText("x", denied)).resolves.toBe(false);
    expect(written).toEqual(["x"]);
  });
});
