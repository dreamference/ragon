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
};
const bootstrap = vi.fn();
const writeSync = vi.fn();

vi.mock("electron", () => ({ app }));
vi.mock("node:fs", () => ({ default: { writeSync } }));
vi.mock("./bootstrap", () => ({ bootstrap }));
vi.mock("./app-protocol", () => ({ registerScheme: () => void calls.push("registerScheme") }));
vi.mock("./egress", () => ({ applySwitches: () => void calls.push("applySwitches") }));
vi.mock("./log-redact", () => ({ installLogRedaction: () => void calls.push("installLogRedaction") }));
vi.mock("./data-folder", () => ({ dataFolder: vi.fn(() => "/tmp/fixture-data") }));
vi.mock("../app.json", () => ({ default: { productName: "Fixture", identifier: "example.fixture" } }));

const originalArgv = process.argv;

async function load(args: string[]): Promise<void> {
  process.argv = ["node", ...args];
  vi.resetModules();
  await import("./early-bootstrap");
}

beforeEach(() => {
  calls.length = 0;
  app.whenReady.mockReturnValue(Promise.resolve());
  app.isPackaged = false;
});

afterEach(() => {
  process.argv = originalArgv;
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
});
