// TerminalView: rendered host, xterm wiring, key handler, hub callbacks and cleanup.
import { beforeEach, describe, expect, it, vi } from "vitest";

import { TerminalHub } from "./terminal";
import { ScriptedServer } from "./scripted-server";

const h = vi.hoisted(() => ({
  effects: [] as Array<() => unknown>,
  host: { offsetWidth: 10 } as { offsetWidth: number },
  term: null as null | Record<string, ReturnType<typeof vi.fn> | unknown>,
  fit: vi.fn(),
  size: { rows: 24, cols: 80 },
  keyHandler: null as null | ((e: Record<string, unknown>) => boolean),
  onData: null as null | ((d: string) => void),
  onResize: null as null | ((s: { rows: number; cols: number }) => void),
}));

vi.mock("react", () => ({
  useEffect: (fn: () => unknown) => void h.effects.push(fn),
  useRef: (initial: unknown) => ({ current: initial === null ? h.host : initial }),
}));
vi.mock("@xterm/xterm/css/xterm.css", () => ({}));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit = h.fit; proposeDimensions = () => h.size; } }));
vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    options: Record<string, unknown> = {};
    rows = h.size.rows;
    cols = h.size.cols;
    loadAddon = vi.fn();
    open = vi.fn();
    write = vi.fn();
    clear = vi.fn();
    focus = vi.fn();
    dispose = vi.fn();
    attachCustomKeyEventHandler = (fn: (e: Record<string, unknown>) => boolean) => void (h.keyHandler = fn);
    onData = (fn: (d: string) => void) => ((h.onData = fn), { dispose: vi.fn() });
    onResize = (fn: (s: { rows: number; cols: number }) => void) => ((h.onResize = fn), { dispose: vi.fn() });
    constructor() {
      h.term = this as unknown as Record<string, unknown>;
    }
  },
}));
vi.mock("./keymap", () => ({
  keyAction: (id: string) => ({ id }),
  matches: (e: { key: string }, a: { id: string }) => e.key === a.id,
}));
vi.mock("./theme", () => ({ theme: () => null }));

import { TerminalView } from "./TerminalView";

function makeHub() {
  const detach = vi.fn();
  const hub = {
    write: vi.fn(async () => {}),
    resize: vi.fn(async () => {}),
    attach: vi.fn((_id: string, _sink: (b: Uint8Array) => void) => detach),
  };
  return { hub, detach, typed: hub as unknown as TerminalHub };
}

beforeEach(() => {
  h.effects.length = 0;
  h.fit.mockClear();
  vi.stubGlobal("getComputedStyle", () => ({ getPropertyValue: (n: string) => (n === "--canvas" ? " #101010 " : "") }));
  vi.stubGlobal("ResizeObserver", class { observe = vi.fn(); disconnect = vi.fn(); });
  vi.stubGlobal("document", { documentElement: {} });
  vi.stubGlobal("requestAnimationFrame", (fn: () => void) => void fn());
});

describe("TerminalView", () => {
  it("renders a hidden or shown application host", () => {
    const m = makeHub();
    const shown = TerminalView({ hub: m.typed, processId: "p1", visible: true, focus: 0 }) as { props: Record<string, unknown> };
    expect(shown.props.role).toBe("application");
    expect(shown.props["aria-label"]).toBe("Terminal");
    expect((shown.props.style as { display: string }).display).toBe("block");
    const hidden = TerminalView({ hub: m.typed, processId: "p1", visible: false, focus: 0 }) as { props: Record<string, unknown> };
    expect((hidden.props.style as { display: string }).display).toBe("none");
  });

  it("attaches the hub, forwards input and size, and cleans up", async () => {
    const m = makeHub();
    TerminalView({ hub: m.typed, processId: "p1", visible: true, focus: 0 });
    const cleanup = h.effects[0]?.() as () => void;
    expect(m.hub.attach).toHaveBeenCalledWith("p1", expect.any(Function));
    h.onData?.("ls\n");
    h.onResize?.({ rows: 24, cols: 80 });
    expect(m.hub.write).toHaveBeenCalledWith("p1", "ls\n");
    expect(m.hub.resize).toHaveBeenCalledWith("p1", 24, 80);
    m.hub.write.mockRejectedValueOnce(new Error("gone"));
    expect(() => h.onData?.("x")).not.toThrow();
    const sink = m.hub.attach.mock.calls[0]?.[1];
    sink?.(new Uint8Array([104]));
    expect((h.term?.write as ReturnType<typeof vi.fn>).mock.calls[0]?.[0]).toEqual(new Uint8Array([104]));
    cleanup();
    expect(m.detach).toHaveBeenCalled();
    expect(h.term?.dispose).toHaveBeenCalled();
  });

  it("clears on the clear key and swallows window shortcuts", () => {
    const m = makeHub();
    TerminalView({ hub: m.typed, processId: "p1", visible: true, focus: 0 });
    h.effects[0]?.();
    const preventDefault = vi.fn();
    expect(h.keyHandler?.({ type: "keydown", key: "clearTerminal", preventDefault })).toBe(false);
    expect(h.term?.clear).toHaveBeenCalled();
    expect(preventDefault).toHaveBeenCalled();
    expect(h.keyHandler?.({ type: "keydown", key: "terminal" })).toBe(false);
    expect(h.keyHandler?.({ type: "keydown", key: "bottomPanel" })).toBe(false);
    expect(h.keyHandler?.({ type: "keydown", key: "a" })).toBe(true);
    expect(h.keyHandler?.({ type: "keyup", key: "clearTerminal" })).toBe(true);
  });

  it("terminal_start_synchronizes_initial_fit_and_term (bug #5904)", () => {
    const server = new ScriptedServer({ "command/exec": () => new Promise(() => {}) });
    const hub = new TerminalHub(server.client);
    const session = hub.start(
      { threadId: null, cwd: "/w", profile: ":workspace", shell: null },
      () => {},
    );
    expect(server.sent).toEqual([]);
    TerminalView({ hub, processId: session.processId, visible: true, focus: 1 });
    h.effects[0]?.();
    h.effects[1]?.();
    expect(server.sent).toEqual([{
      method: "command/exec",
      params: expect.objectContaining({
        size: h.size,
        env: { TERM: "xterm-256color" },
        permissionProfile: ":workspace",
      }),
    }]);
  });

  it("fits and focuses when it becomes visible", () => {
    const m = makeHub();
    TerminalView({ hub: m.typed, processId: "p1", visible: true, focus: 1 });
    h.effects[0]?.();
    h.effects[1]?.();
    expect(h.fit).toHaveBeenCalled();
    expect(h.term?.focus).toHaveBeenCalled();
    h.fit.mockClear();
    h.effects.length = 0;
    TerminalView({ hub: m.typed, processId: "p1", visible: false, focus: 2 });
    h.effects[1]?.();
    expect(h.fit).not.toHaveBeenCalled();
  });
});
