// early-bootstrap.ts runs at import: `--version` prints and exits, otherwise the pre-ready
// setup runs and `bootstrap` follows `whenReady`. Each case re-imports the module with mocks.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const calls: string[] = [];
const app = {
  setName: vi.fn((name: string) => void calls.push(`setName:${name}`)),
  setPath: vi.fn(),
  getVersion: vi.fn(() => "1.2.3"),
  isPackaged: false,
  exit: vi.fn(),
  whenReady: vi.fn(),
  on: vi.fn(),
  dock: { hide: vi.fn() },
};
const bootstrap = vi.fn();
const dialog = { showErrorBox: vi.fn() };
const installed = { installedVersion: vi.fn<() => string[] | null>(() => null), startInstead: vi.fn(async () => 0) };
const writeSync = vi.fn();

vi.mock("electron", () => ({ app, dialog }));
vi.mock("./installed-version", () => installed);
vi.mock("node:fs", () => ({ default: { writeSync } }));
vi.mock("./bootstrap", () => ({ bootstrap }));
vi.mock("./app-protocol", () => ({ registerScheme: () => void calls.push("registerScheme") }));
vi.mock("./egress", () => ({ applySwitches: () => void calls.push("applySwitches") }));
vi.mock("./log-redact", () => ({ installLogRedaction: () => void calls.push("installLogRedaction") }));
vi.mock("./data-folder", () => ({ dataFolder: vi.fn(() => "/tmp/fixture-data"), homeFolder: vi.fn(() => null) }));
vi.mock("../app.json", () => ({ default: { productName: "Fixture", identifier: "example.fixture" } }));

const originalArgv = process.argv;
const originalPlatform = process.platform;

/** Which system the app believes to run on. */
function on(platform: NodeJS.Platform): void {
  Object.defineProperty(process, "platform", { value: platform });
}

async function load(args: string[]): Promise<void> {
  process.argv = ["node", ...args];
  vi.resetModules();
  await import("./early-bootstrap");
}

beforeEach(() => {
  calls.length = 0;
  app.whenReady.mockReturnValue(Promise.resolve());
  app.isPackaged = false;
  on("linux");
});

afterEach(() => {
  process.argv = originalArgv;
  on(originalPlatform);
  vi.clearAllMocks();
});

describe("early-bootstrap", () => {
  it("prints the version and exits 0 without any setup on --version", async () => {
    await load(["main.js", "--version"]);
    expect(writeSync).toHaveBeenCalledWith(1, "Fixture 1.2.3\nragon: not bundled\n");
    expect(app.exit).toHaveBeenCalledWith(0);
    expect(calls).toEqual([]);
    expect(app.whenReady).not.toHaveBeenCalled();
  });

  it("runs the setup in order, sets the data folder and bootstraps once ready", async () => {
    await load(["main.js"]);
    expect(calls).toEqual(["installLogRedaction", "applySwitches", "registerScheme", "setName:Fixture"]);
    expect(app.setPath).toHaveBeenCalledWith("userData", "/tmp/fixture-data");
    expect(writeSync).not.toHaveBeenCalled();
    await Promise.resolve();
    expect(bootstrap).toHaveBeenCalledTimes(1);
  });

  it("skips setPath when there is no data folder", async () => {
    const { dataFolder } = await import("./data-folder");
    vi.mocked(dataFolder).mockReturnValueOnce(null);
    await load(["main.js"]);
    expect(app.setPath).not.toHaveBeenCalled();
  });

  it("takes the home folder of the environment, and starts with the account's when Electron refuses it", async () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => undefined);
    const { homeFolder } = await import("./data-folder");
    vi.mocked(homeFolder).mockReturnValue("D:\\scratch");
    await load(["main.js"]);
    expect(app.setPath).toHaveBeenCalledWith("home", "D:\\scratch");
    app.setPath.mockImplementation((name: string) => {
      if (name === "home") throw new Error("no such folder");
    });
    bootstrap.mockClear();
    await load(["main.js"]);
    vi.mocked(homeFolder).mockReturnValue(null);
    app.setPath.mockReset();
    await vi.waitFor(() => expect(bootstrap).toHaveBeenCalledTimes(1));
    expect(app.exit).not.toHaveBeenCalled();
    expect(error).toHaveBeenCalledWith("ragon-app: the home folder D:\\scratch cannot be used: no such folder");
    error.mockRestore();
  });

  it("logs and exits 1 when bootstrap fails", async () => {
    const error = vi.spyOn(console, "error").mockImplementation(() => undefined);
    bootstrap.mockImplementationOnce(() => {
      throw new Error("boom");
    });
    await load(["main.js"]);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(error).toHaveBeenCalledWith("ragon-app: boom");
    expect(app.exit).toHaveBeenCalledWith(1);
    error.mockRestore();
  });

  it("starts the installed version in its place, and nothing of its own", async () => {
    app.isPackaged = true;
    installed.installedVersion.mockReturnValueOnce(["/versions/0.9.13/app/Ragon"]);
    installed.startInstead.mockResolvedValueOnce(3);
    await load(["--thread", "t1"]);
    expect(installed.startInstead).toHaveBeenCalledWith(["/versions/0.9.13/app/Ragon"], ["--thread", "t1"]);
    await vi.waitFor(() => expect(app.exit).toHaveBeenCalledWith(3));
    expect(calls).toEqual([]);
    expect(app.whenReady).not.toHaveBeenCalled();
  });

  it("hands the link over that started it on a Mac", async () => {
    on("darwin");
    app.isPackaged = true;
    installed.installedVersion.mockReturnValueOnce(["/versions/0.9.13/app/Contents/MacOS/Ragon"]);
    const event = { preventDefault: vi.fn() };
    // The system sends the link while the app starts.
    app.whenReady.mockImplementationOnce(async () => {
      const [, opened] = app.on.mock.calls.find(([name]) => name === "open-url")!;
      opened(event, "ragon://threads/t1");
    });
    await load(["--work"]);
    await vi.waitFor(() => expect(app.exit).toHaveBeenCalledWith(0));
    expect(installed.startInstead).toHaveBeenCalledWith(
      ["/versions/0.9.13/app/Contents/MacOS/Ragon"], ["--work", "ragon://threads/t1"],
    );
    expect(event.preventDefault).toHaveBeenCalled();
    expect(app.dock.hide).toHaveBeenCalled();
    expect(bootstrap).not.toHaveBeenCalled();
  });

  it("says why and ends when no version may start", async () => {
    app.isPackaged = true;
    const said = vi.spyOn(console, "error").mockImplementation(() => {});
    installed.installedVersion.mockImplementationOnce(() => {
      throw new Error("Ragon was not started: an update is unfinished.");
    });
    await load([]);
    await vi.waitFor(() => expect(app.exit).toHaveBeenCalledWith(1));
    expect(dialog.showErrorBox).toHaveBeenCalledWith("Fixture", "Ragon was not started: an update is unfinished.");
    expect(said).toHaveBeenCalledWith("ragon-app: Ragon was not started: an update is unfinished.");
    expect(calls).toEqual([]);
    expect(bootstrap).not.toHaveBeenCalled();
  });

  it("asks nobody in a build that is not packaged", async () => {
    await load([]);
    expect(installed.installedVersion).not.toHaveBeenCalled();
    expect(calls).toContain("registerScheme");
  });
});
