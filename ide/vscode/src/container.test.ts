import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, test } from "vitest";
import switchTable from "../../../ragon-rs/automations-sched/tests/fixtures/automation_switch.json";
import { devContainersEnabled, INSTALL_COMMAND, offerInstall, placement } from "./container";

const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
let home = "";
beforeEach(() => {
  home = mkdtempSync(join(tmpdir(), "ragon-devc-"));
});
afterEach(() => rmSync(home, { recursive: true, force: true }));

test("a container remote is recognised, a local or ssh one is not", () => {
  expect(placement("dev-container")).toBe("container");
  expect(placement("attached-container")).toBe("container");
  expect(placement(undefined)).toBe("local");
  expect(placement("ssh-remote")).toBe("local");
  expect(placement("wsl")).toBe("local");
});

test("the extension runs in the container: workspace kind only, nothing forwarded", () => {
  expect(manifest.extensionKind).toEqual(["workspace"]);
  expect(JSON.stringify(manifest)).not.toMatch(/forwardPorts|"ui"/);
});

test("the switch is off unless config.toml turns it on", () => {
  expect(devContainersEnabled(null)).toBe(false);
  expect(devContainersEnabled(home)).toBe(false);
  for (const [toml, on] of [
    ["[features]\nide_dev_containers = true\n", true],
    ["[features]\nide_dev_containers = false\n", false],
    ['[features]\nide_dev_containers = "true"\n', false],
    ["not toml [", false],
  ] as const) {
    writeFileSync(join(home, "config.toml"), toml);
    expect(devContainersEnabled(home), toml).toBe(on);
  }
});

test("a requirements file pins the switch off", () => {
  writeFileSync(join(home, "config.toml"), "[features]\nide_dev_containers = true\n");
  writeFileSync(join(home, "requirements.toml"), "[features]\nide_dev_containers = false\n");
  expect(devContainersEnabled(home)).toBe(false);
});

test("the offer copies the release's install command only when the action is chosen", async () => {
  expect(INSTALL_COMMAND).toBe("curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash");
  const copied: string[] = [];
  const make = (answer: string | undefined) => ({
    offer: async () => answer,
    copy: async (text: string) => void copied.push(text),
  });
  expect(await offerInstall(make(undefined), "m", "Copy")).toBe(false);
  expect(copied).toEqual([]);
  expect(await offerInstall(make("Copy"), "m", "Copy")).toBe(true);
  expect(copied).toEqual([INSTALL_COMMAND]);
});

// The administrator's switch for this feature is read by the rule of the automations switch (#2656).
test("the administrator's switch reads every case of the table the scheduler is held to", () => {
  const file = join(home, "requirements.toml");
  writeFileSync(join(home, "config.toml"), "[features]\nide_dev_containers = true\n");
  expect(devContainersEnabled(home), "no file").toBe(true);
  for (const [content, refused] of [...switchTable.files, ...switchTable.bytes]) {
    const text = typeof content === "string" ? content.replaceAll("in_app_local_automation", "ide_dev_containers") : Buffer.from(content as number[]);
    writeFileSync(file, text);
    expect(devContainersEnabled(home), String(text)).toBe(!refused);
  }
  rmSync(file);
  mkdirSync(file);
  expect(devContainersEnabled(home), "a folder in place of the file").toBe(false);
});
