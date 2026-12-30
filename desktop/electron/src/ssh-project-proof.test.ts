import { execFileSync } from "node:child_process";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, expect, it } from "vitest";

let temp: string | undefined;
afterEach(async () => {
  if (temp) await fs.rm(temp, { recursive: true, force: true });
});

it.skipIf(process.platform !== "linux").fails("binds the SSH proof executables into its isolated mount (bug #5165)", async () => {
  temp = await fs.mkdtemp(path.join(os.tmpdir(), "ssh-proof-"));
  const node = path.join(temp, "node");
  const candidate = path.join(temp, "candidate");
  for (const executable of [node, candidate]) {
    await fs.writeFile(executable, "#!/bin/sh\nexit 0\n", { mode: 0o700 });
  }
  // Inspect the exact namespace that the proof asks bubblewrap to create.
  await fs.writeFile(path.join(temp, "bwrap"), `#!/bin/sh\nprintf '%s\\0' "$@"\n`, { mode: 0o700 });
  const proof = path.resolve(__dirname, "../../../scripts/ci/ssh_project_proof.sh");
  const args = execFileSync("bash", [proof, candidate], {
    encoding: "utf8", env: { ...process.env, RUNNER_TEMP: temp, PATH: `${temp}:${process.env.PATH}` },
  }).split("\0");
  const tmpfs = args.findIndex((arg, index) => arg === "--tmpfs" && args[index + 1] === "/mnt");
  const roBindAfterTmpfs = (source: string, destination: string) => args.some((arg, index) =>
    index > tmpfs && arg === "--ro-bind" && args[index + 1] === source && args[index + 2] === destination);
  const proofBin = "/mnt/ssh-project/.proof-bin";
  expect(tmpfs).toBeGreaterThan(-1);
  expect(args[args.indexOf("RAGON_REQUIRE_REAL") + 1]).toBe("1");
  expect(roBindAfterTmpfs(await fs.realpath(node), `${proofBin}/node`)).toBe(true);
  expect(roBindAfterTmpfs(await fs.realpath(candidate), `${proofBin}/ragon`)).toBe(true);
  expect(args[args.indexOf("PATH") + 1]).toMatch(/^\/mnt\/ssh-project\/\.proof-bin:/);
  expect(args[args.indexOf("RAGON_SSH_PROOF_BIN") + 1]).toBe(`${proofBin}/ragon`);
});
