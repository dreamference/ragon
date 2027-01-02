// Terminal tabs (DESKTOP_PARITY §2.7) against a scripted app-server stand-in: a tab is a PTY the
// server runs with command/exec under the composer's permissions, its keystrokes and size go back,
// its output reaches the tab (also what came before the tab was drawn), Close terminates it, and
// Send to the thread gives the agent the recent output without the terminal's control sequences.
import { describe, expect, it, vi } from "vitest";

import { ScriptedServer } from "./scripted-server";
import { TerminalHub, decode, encode, plainTail, shellCommand, terminalMessage } from "./terminal";

describe("a terminal tab", () => {
  it("runs a login shell under the thread's permission profile and echoes what is typed", async () => {
    let finish: (code: number) => void = () => {};
    const server = new ScriptedServer({
      "command/exec": () => new Promise((resolve) => { finish = (code) => resolve({ exitCode: code, stdout: "", stderr: "" }); }),
      "command/exec/write": (params, self) => {
        // The PTY echoes the line and the shell answers.
        const typed = new TextDecoder().decode(decode(params.deltaBase64 as string));
        self.notify("command/exec/outputDelta", { processId: params.processId, stream: "stdout", deltaBase64: encode(`${typed.replace(/\r/g, "\r\n")}\x1b[32mhello\x1b[0m\r\n$ `), capReached: false });
        return {};
      },
      "command/exec/resize": () => ({}),
      "command/exec/terminate": () => {
        finish(130);
        return {};
      },
    });
    // The stand-in answers command/exec only when the process ends, as the server does.
    server.client.onNotification = (notification) => hub.deliver(notification);
    const hub = new TerminalHub(server.client);
    const exits: [string, number | null, string | null][] = [];
    const session = hub.start({ threadId: "t", cwd: "/w/app", profile: ":workspace", shell: null }, (id, { exitCode, error }) => exits.push([id, exitCode, error]));
    expect(session).toMatchObject({ threadId: "t", cwd: "/w/app", title: "Terminal", exitCode: null });
    await hub.resize(session.processId, 24, 100);
    expect(server.sent[0]).toEqual({ method: "command/exec", params: {
      command: ["/bin/sh", "-c", 'exec "${SHELL:-/bin/bash}" -l'], processId: session.processId, tty: true, disableTimeout: true, disableOutputCap: true,
      cwd: "/w/app", size: { rows: 24, cols: 100 }, env: { TERM: "xterm-256color" }, permissionProfile: ":workspace" } });

    // Output that arrives before the tab is drawn is kept for it.
    await hub.write(session.processId, "echo hello\r");
    await new Promise((resolve) => setTimeout(resolve, 5));
    const seen: string[] = [];
    const detach = hub.attach(session.processId, (bytes) => seen.push(new TextDecoder().decode(bytes)));
    expect(seen.join("")).toContain("echo hello");
    expect(server.sent[1]).toEqual({ method: "command/exec/write", params: { processId: session.processId, deltaBase64: encode("echo hello\r") } });

    await hub.resize(session.processId, 40, 120);
    expect(server.sent[2]).toEqual({ method: "command/exec/resize", params: { processId: session.processId, size: { rows: 40, cols: 120 } } });
    expect(hub.tail(session.processId)).toBe("echo hello\nhello\n$");
    expect(terminalMessage("/w/app", "hello")).toBe("Here is what my terminal in /w/app shows:\n\n```\nhello\n```");

    await hub.terminate(session.processId);
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(exits).toEqual([[session.processId, 130, null]]);
    detach();
  });

  it("runs an environment action as a script, or the configured shell", () => {
    expect(shellCommand("/usr/bin/fish")).toEqual(["/usr/bin/fish", "-l"]);
    expect(shellCommand("/usr/bin/fish", "npm start")).toEqual(["/usr/bin/fish", "-l", "-c", "npm start"]);
    expect(shellCommand(null, "npm start")).toEqual(["/bin/sh", "-c", 'exec "${SHELL:-/bin/bash}" -l -c "$0"', "npm start"]);
  });

  it("starts at a usual size when no pane shows it, and never later by itself (#5904)", async () => {
    vi.useFakeTimers();
    try {
      const server = new ScriptedServer({ "command/exec": () => new Promise(() => {}), "command/exec/resize": () => ({}) });
      const hub = new TerminalHub(server.client);
      const options = { threadId: "t", cwd: "/w", profile: null, shell: null, script: "make check" };
      const hidden = hub.start(options, () => {});
      const closed = hub.start(options, () => {});
      await hub.terminate(closed.processId);
      const forgotten = hub.start(options, () => {});
      hub.forget(forgotten.processId);
      vi.advanceTimersByTime(1000);
      expect(server.sent.map(({ method, params }) => [method, (params as { processId: string }).processId, (params as { size: object }).size]))
        .toEqual([["command/exec", hidden.processId, { rows: 24, cols: 100 }]]);
      // The pane shown later only gives the running command its size.
      await hub.resize(hidden.processId, 10, 40);
      vi.advanceTimersByTime(5000);
      expect(server.sent.map(({ method }) => method)).toEqual(["command/exec", "command/exec/resize"]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("reports a refused command/exec as the tab's error", async () => {
    const server = new ScriptedServer({});
    const hub = new TerminalHub(server.client);
    const exits: [number | null, string | null][] = [];
    const session = hub.start({ threadId: null, cwd: "/w", profile: null, shell: null }, (_id, { exitCode, error }) => exits.push([exitCode, error]));
    await hub.resize(session.processId, 24, 80);
    await new Promise((resolve) => setTimeout(resolve, 5));
    expect(exits).toEqual([[-1, "not scripted: command/exec"]]);
    expect(server.sent[0].params).not.toHaveProperty("permissionProfile");
  });
});

describe("a terminal tab drawn in another window (DESKTOP_ELECTRON §13)", () => {
  const delta = (processId: string, text: string) => ({ method: "command/exec/outputDelta", params: { processId, stream: "stdout", deltaBase64: encode(text), capReached: false } }) as never;

  it("starts from what the app kept, drops what it already holds, then follows the output", async () => {
    const server = new ScriptedServer({});
    let answer: (bytes: Uint8Array) => void = () => {};
    const asked: string[] = [];
    const hub = new TerminalHub(server.client, (processId) => {
      asked.push(processId);
      return new Promise((resolve) => (answer = resolve));
    });
    // Output before the view, and while the main process answers: both are in its answer.
    hub.deliver(delta("term-9", "one "));
    const seen: string[] = [];
    const detach = hub.attach("term-9", (bytes) => seen.push(new TextDecoder().decode(bytes)));
    hub.deliver(delta("term-9", "two "));
    expect(seen).toEqual([]);
    answer(new TextEncoder().encode("zero one two "));
    await new Promise((resolve) => setTimeout(resolve, 0));
    hub.deliver(delta("term-9", "three"));
    expect(seen.join("")).toBe("zero one two three");
    expect(asked).toEqual(["term-9"]);
    expect(hub.tail("term-9")).toBe("zero one two three");
    detach();
    // Drawn again (a pane docked back): from the start again, never twice.
    const again: string[] = [];
    hub.attach("term-9", (bytes) => again.push(new TextDecoder().decode(bytes)));
    answer(new TextEncoder().encode("zero one two three"));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(again.join("")).toBe("zero one two three");
    const tail = hub.tailFrom("term-9");
    answer(new TextEncoder().encode("zero\r\none two three"));
    expect(await tail).toBe("zero\none two three");
  });

  it("keeps a bounded amount for a tab no view of this window draws", () => {
    const server = new ScriptedServer({});
    const hub = new TerminalHub(server.client);
    for (let index = 0; index < 40; index++) hub.deliver(delta("term-1", "x".repeat(64 * 1024)));
    const seen: Uint8Array[] = [];
    hub.attach("term-1", (bytes) => seen.push(bytes));
    expect(seen.reduce((sum, bytes) => sum + bytes.length, 0)).toBeLessThanOrEqual(1024 * 1024);
  });
});

describe("a terminal's text for the thread", () => {
  it("keeps a character whose bytes came in two deltas", () => {
    const hub = new TerminalHub(new ScriptedServer({}).client);
    for (const byte of [0xc3, 0xa9]) {
      hub.deliver({ method: "command/exec/outputDelta", params: { processId: "p1", stream: "stdout", deltaBase64: btoa(String.fromCharCode(byte)), capReached: false } } as never);
    }
    expect(hub.tail("p1", 5)).toBe("é");
  });
});

describe("a tab's output as text", () => {
  it("plain_tail_keeps_text_between_st_terminated_osc_sequences (bug #5902)", () => {
    const output = "\x1b]0;title\x1b\\hello\r\n\x1b]0;next\x1b\\world\r\nprogress 1\rprogress 2";
    expect(plainTail(output)).toBe("hello\nworld\nprogress 2");
    expect(plainTail(output, 2)).toBe("world\nprogress 2");
  });

  it("drops the terminal's other escapes too: a character set, keypad modes, cursor saves", () => {
    // `tput sgr0` writes ESC ( B before ESC [ m; less writes ESC = and ESC >.
    expect(plainTail("\x1b(B\x1b[mdone\x1b=\x1b>\x1b7 ok\x1b8\x1b]0;title\x07")).toBe("done ok");
  });
});

describe("a terminal on a Windows folder", () => {
  // Bug #6339: with no shell set, a tab and every environment action asked for /bin/sh.
  const argv = async (cwd: string, shell: string | null, script: string | null = null) => {
    const server = new ScriptedServer({ "command/exec": () => new Promise(() => {}), "command/exec/resize": () => ({}) });
    const hub = new TerminalHub(server.client);
    const session = hub.start({ threadId: null, cwd, profile: null, shell, script }, () => {});
    await hub.resize(session.processId, 24, 100);
    return (server.sent[0].params as { command: string[] }).command;
  };

  it("opens WSL and runs actions through its Linux shell (#6621)", async () => {
    const cwd = "C:\\work\\app";
    expect(await argv(cwd, "wsl.exe")).toEqual(["wsl.exe"]);
    const shell = "C:\\Windows\\System32\\WSL.EXE";
    const script = 'printf "%s\\n" "$PWD"';
    expect(await argv(cwd, shell, script)).toEqual([shell, "-e", "sh", "-lc", script]);
  });

  it.each(["C:\\work\\app", "d:/work/app", "\\\\host\\share\\app"])("names Windows' own shell, not /bin/sh (bug #6339, %s)", async (cwd) => {
    expect(await argv(cwd, null)).toEqual(["powershell.exe", "-NoLogo"]);
    expect(await argv(cwd, null, "npm start")).toEqual(["powershell.exe", "-NoLogo", "-Command", "npm start"]);
  });

  it("does not hand cmd.exe or PowerShell a login flag (bug #6339)", async () => {
    const cmd = "C:\\Windows\\System32\\cmd.exe";
    expect(await argv("C:\\work", cmd)).toEqual([cmd]);
    expect(await argv("C:\\work", cmd, "npm start")).toEqual([cmd, "/d", "/s", "/c", "npm start"]);
    expect(await argv("C:\\work", "pwsh")).toEqual(["pwsh"]);
    expect(await argv("C:\\work", "pwsh", "npm start")).toEqual(["pwsh", "-NoLogo", "-Command", "npm start"]);
  });

  it("keeps a set Git Bash a login shell, and a POSIX folder as before (bug #6339)", async () => {
    const bash = "C:\\Program Files\\Git\\bin\\bash.exe";
    expect(await argv("C:\\work", bash)).toEqual([bash, "-l"]);
    expect(await argv("C:\\work", bash, "npm start")).toEqual([bash, "-l", "-c", "npm start"]);
    expect((await argv("/w/app", null))[0]).toBe("/bin/sh");
  });
});
