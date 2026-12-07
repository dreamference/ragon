import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { findRagon, INSTALL_COMMAND, offerInstall, placement, startup } from "./container";

const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
const probe = (present: string[], env: Record<string, string> = { PATH: "/usr/bin:/opt/bin", HOME: "/home/user" }) => ({
  env,
  isExecutable: (p: string) => present.includes(p),
});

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

test("ragon is found on the container's PATH, then in the installer's folder", () => {
  expect(findRagon(probe(["/opt/bin/ragon"]))).toBe("/opt/bin/ragon");
  expect(findRagon(probe(["/home/user/.local/bin/ragon"]))).toBe("/home/user/.local/bin/ragon");
  expect(findRagon(probe(["/usr/bin/ragon", "/opt/bin/ragon"]))).toBe("/usr/bin/ragon");
  expect(findRagon(probe([]))).toBeUndefined();
  expect(findRagon(probe([], {}))).toBeUndefined();
});

test("a container with ragon starts as a local machine does: same lookup, same result shape", () => {
  const p = probe(["/usr/bin/ragon"]);
  const inside = startup("dev-container", p);
  const local = startup(undefined, p);
  expect(inside).toEqual({ kind: "ready", placement: "container", ragon: "/usr/bin/ragon" });
  expect(local).toEqual({ kind: "ready", placement: "local", ragon: "/usr/bin/ragon" });
  expect(Object.keys(inside!)).toEqual(Object.keys(local!));
});

test("a container without ragon offers the install command and nothing else", () => {
  expect(startup("dev-container", probe([]))).toEqual({ kind: "install-offer", command: INSTALL_COMMAND });
  expect(startup(undefined, probe([]))).toBeUndefined();
  expect(INSTALL_COMMAND).toMatch(/^curl -fsSL https:\/\/github\.com\/dreamference\/ragon\/releases\/latest\/download\/install\.sh \| bash$/);
});

test("the offer copies the command only when the action is chosen", async () => {
  const copied: string[] = [];
  const make = (answer: string | undefined) => ({
    offer: async () => answer,
    copy: async (t: string) => void copied.push(t),
  });
  expect(await offerInstall(make(undefined), "m", "Copy")).toBe(false);
  expect(copied).toEqual([]);
  expect(await offerInstall(make("Copy"), "m", "Copy")).toBe(true);
  expect(copied).toEqual([INSTALL_COMMAND]);
});
