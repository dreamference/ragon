// What the packaged app does once Electron is ready, with the real bootstrap.ts, app-identity.ts and
// egress.ts: the single-instance lock, the session rules that keep Chromium's permissions and
// spellcheck quiet, then `main` with what the command line asked for. early-bootstrap.test.ts mocks
// bootstrap whole, and the session rules were never called by any test (fake-tests audit rows 96, 98).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const session = vi.hoisted(() => ({
  setPermissionRequestHandler: vi.fn(),
  setPermissionCheckHandler: vi.fn(),
  setSpellCheckerDictionaryDownloadURL: vi.fn(),
  setSpellCheckerEnabled: vi.fn(),
}));
const app = vi.hoisted(() => ({
  requestSingleInstanceLock: vi.fn(() => true),
  setAsDefaultProtocolClient: vi.fn(),
  setAppUserModelId: vi.fn(),
  isPackaged: true,
  quit: vi.fn(),
  exit: vi.fn(),
  commandLine: { appendSwitch: vi.fn() },
}));
const shell = vi.hoisted(() => ({ readShortcutLink: vi.fn(), writeShortcutLink: vi.fn(() => true) }));
const installedVersion = vi.hoisted(() => vi.fn((_program: string): string[] | null => null));
const main = vi.hoisted(() => vi.fn(async () => {}));

vi.mock("electron", () => ({ app, shell, session: { defaultSession: session } }));
vi.mock("./main", () => ({ main }));
// What a machine that keeps two versions starts in place of a program (its own tests: installed-version).
vi.mock("./installed-version", () => ({ installedVersion }));

import { bootstrap } from "./bootstrap";

type Request = (contents: unknown, permission: string, callback: (granted: boolean) => void, details: object) => void;
type Check = (contents: unknown, permission: string, origin: string, details: object) => boolean;

beforeEach(() => {
  vi.clearAllMocks();
  vi.stubEnv("RAGON_APP_AUDIT", undefined);
  app.requestSingleInstanceLock.mockReturnValue(true);
});
afterEach(() => vi.unstubAllEnvs());

describe("the app once Electron is ready", () => {
  it("applies the session rules, then runs main with the command line", async () => {
    const argv = process.argv;
    process.argv = ["node", "ragon-app", "--work", "/some/project"];
    try {
      await bootstrap();
    } finally {
      process.argv = argv;
    }
    expect(main).toHaveBeenCalledTimes(1);
    expect(session.setPermissionRequestHandler).toHaveBeenCalledTimes(1);
    expect(session.setPermissionCheckHandler).toHaveBeenCalledTimes(1);
    // Spellcheck downloads nothing: its dictionary URL is the app's own scheme.
    expect(session.setSpellCheckerDictionaryDownloadURL).toHaveBeenCalledWith("app://-/dictionaries/");
    expect(session.setPermissionRequestHandler.mock.invocationCallOrder[0]).toBeLessThan(main.mock.invocationCallOrder[0]);

    // The handlers it installed grant the clipboard and the app's own microphone, and nothing else.
    const request = session.setPermissionRequestHandler.mock.calls[0][0] as unknown as Request;
    const answer = (permission: string, details: object) => {
      let granted: boolean | null = null;
      request(null, permission, (value) => (granted = value), details);
      return granted;
    };
    expect(answer("clipboard-sanitized-write", {})).toBe(true);
    expect(answer("media", { mediaTypes: ["audio"], requestingUrl: "app://-/index.html" })).toBe(true);
    expect(answer("media", { mediaTypes: ["audio"], requestingUrl: "https://example.com/" })).toBe(false);
    expect(answer("media", { mediaTypes: ["audio", "video"], requestingUrl: "app://-/" })).toBe(false);
    for (const permission of ["geolocation", "notifications", "midi", "openExternal", "fullscreen"]) expect(answer(permission, { requestingUrl: "app://-/" })).toBe(false);
    const check = session.setPermissionCheckHandler.mock.calls[0][0] as unknown as Check;
    expect(check(null, "media", "app://-", { mediaType: "audio" })).toBe(true);
    expect(check(null, "media", "https://example.com", { mediaType: "audio" })).toBe(false);
    expect(check(null, "geolocation", "app://-", {})).toBe(false);
  });

  it("turns spellcheck off when the dictionary URL cannot be set", async () => {
    session.setSpellCheckerDictionaryDownloadURL.mockImplementationOnce(() => {
      throw new Error("not supported on this platform");
    });
    await bootstrap();
    expect(session.setSpellCheckerEnabled).toHaveBeenCalledWith(false);
  });

  it("hands over to the running instance and starts nothing when it is a second one", async () => {
    app.requestSingleInstanceLock.mockReturnValue(false);
    await bootstrap();
    expect(app.quit).toHaveBeenCalled();
    expect(app.exit).not.toHaveBeenCalled();
    expect(main).not.toHaveBeenCalled();
    expect(session.setPermissionRequestHandler).not.toHaveBeenCalled();
  });

  it("fails the startup audit if another instance holds the lock", async () => {
    vi.stubEnv("RAGON_APP_AUDIT", "8");
    app.requestSingleInstanceLock.mockReturnValue(false);
    await bootstrap();
    expect(app.exit).toHaveBeenCalledWith(1);
    expect(app.quit).not.toHaveBeenCalled();
    expect(main).not.toHaveBeenCalled();
  });
});

// Windows keeps one handler for `ragon://` per user. Only the copy installer.nsi installed may take it: a
// portable or extracted copy would leave it pointing at a folder that is later deleted.
describe("the ragon:// handler on Windows", () => {
  const platform = process.platform;
  const execPath = process.execPath;
  let folder = "";

  // The Start menu entry installer.nsi makes, pointing where it put the app.
  const startMenuStarts = (target: string) =>
    shell.readShortcutLink.mockImplementation((file: string) => {
      if (!file.endsWith("\\Start Menu\\Programs\\Ragon.lnk")) throw new Error("no such shortcut");
      return { target };
    });

  beforeEach(() => {
    folder = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-copy-"));
    vi.stubEnv("APPDATA", path.join(folder, "AppData"));
    Object.defineProperty(process, "platform", { value: "win32" });
    Object.defineProperty(process, "execPath", { value: path.join(folder, "Ragon.exe"), configurable: true, writable: true });
    shell.readShortcutLink.mockImplementation(() => {
      throw new Error("no such shortcut");
    });
    installedVersion.mockImplementation(() => null);
  });
  afterEach(() => {
    Object.defineProperty(process, "platform", { value: platform });
    Object.defineProperty(process, "execPath", { value: execPath, configurable: true, writable: true });
    fs.rmSync(folder, { recursive: true, force: true });
  });

  it("#6644: a portable copy leaves the installed copy's handler alone", async () => {
    startMenuStarts(path.join(folder, "Programs", "Ragon", "App", "Ragon.exe"));
    await bootstrap();
    expect(main).toHaveBeenCalledTimes(1);
    expect(app.setAsDefaultProtocolClient).not.toHaveBeenCalled();
  });

  it("#6644: a redirected-APPDATA launch with no Start menu entry leaves the handler alone", async () => {
    await bootstrap();
    expect(main).toHaveBeenCalledTimes(1);
    expect(app.setAsDefaultProtocolClient).not.toHaveBeenCalled();
  });

  it("the installed copy takes it", async () => {
    startMenuStarts(process.execPath);
    await bootstrap();
    expect(app.setAsDefaultProtocolClient).toHaveBeenCalledWith("ragon");
  });

  it("the version started in the installed one's place takes it", async () => {
    const entry = path.join(folder, "Programs", "Ragon", "App", "Ragon.exe");
    startMenuStarts(entry);
    installedVersion.mockImplementation((program) => (program === entry ? [process.execPath] : null));
    await bootstrap();
    expect(app.setAsDefaultProtocolClient).toHaveBeenCalledWith("ragon");
  });

  it("leaves Linux and macOS registering as before, with no Start menu to read", async () => {
    Object.defineProperty(process, "platform", { value: "linux" });
    await bootstrap();
    expect(app.setAsDefaultProtocolClient).toHaveBeenCalledWith("ragon");
    expect(shell.readShortcutLink).not.toHaveBeenCalled();
  });
});
