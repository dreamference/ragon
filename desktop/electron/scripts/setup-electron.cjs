// Provision the source checkout's Electron binary without invoking an npm lifecycle hook.
const { createHash } = require("node:crypto");
const { createReadStream } = require("node:fs");
const fs = require("node:fs/promises");
const path = require("node:path");

const executables = {
  darwin: "Electron.app/Contents/MacOS/Electron",
  linux: "electron",
  win32: "electron.exe",
};

async function verifyArchive(archive, expected) {
  const sha256 = createHash("sha256");
  for await (const chunk of createReadStream(archive)) sha256.update(chunk);
  if (sha256.digest("hex") !== expected) {
    throw new Error(`Electron archive SHA-256 mismatch: ${path.basename(archive)}`);
  }
}

async function setup() {
  const { downloadArtifact } = require("@electron/get");
  const { extract } = require("@electron-internal/extract-zip");
  const directory = path.dirname(require.resolve("electron/package.json"));
  const { version } = require("electron/package.json");
  const locked = require("../package-lock.json").packages["node_modules/electron"];
  if (version !== locked.version) throw new Error("Run npm ci --ignore-scripts to install the pinned Electron package");

  const { platform, arch } = process;
  const executable = executables[platform];
  const archiveName = `electron-v${version}-${platform}-${arch}.zip`;
  // The lockfile's npm tarball integrity protects these per-platform SHA-256 pins.
  const checksums = require(path.join(directory, "checksums.json"));
  if (!executable || !/^[a-f0-9]{64}$/.test(checksums[archiveName] || "")) {
    throw new Error(`No pinned Electron archive for ${platform}/${arch}`);
  }
  const marker = path.join(directory, "path.txt");
  const dist = path.join(directory, "dist");
  try {
    if ((await fs.readFile(marker, "utf8")) === executable &&
        (await fs.readFile(path.join(dist, "version"), "utf8")).trim().replace(/^v/, "") === version) {
      await fs.access(path.join(dist, executable));
      return;
    }
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
  }

  const cacheRoot = process.env.electron_config_cache || process.env.npm_config_electron_cache ||
    process.env.ELECTRON_CACHE || undefined;
  const archive = await downloadArtifact({
    version, artifactName: "electron", platform, arch, checksums, cacheRoot,
  });
  // Verify cache hits too. The download library may reuse an archive without rechecking it.
  await verifyArchive(archive, checksums[archiveName]);
  const staging = await fs.mkdtemp(path.join(directory, ".runtime-"));
  try {
    const unpacked = path.join(staging, "dist");
    await fs.mkdir(unpacked);
    await extract(archive, { dir: unpacked });
    await fs.access(path.join(unpacked, executable));
    await fs.writeFile(path.join(staging, "path.txt"), executable);
    // Publish the marker only after the verified executable is in place.
    await fs.rm(marker, { force: true });
    await fs.rm(dist, { recursive: true, force: true });
    await fs.rename(unpacked, dist);
    await fs.rename(path.join(staging, "path.txt"), marker);
  } finally {
    await fs.rm(staging, { recursive: true, force: true });
  }
}

if (require.main === module) {
  setup().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
module.exports = { verifyArchive };
