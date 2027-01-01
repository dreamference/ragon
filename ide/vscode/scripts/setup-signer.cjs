// Make the lockfile's native signer available to vsce without its postinstall or download fallbacks.
const fs = require("node:fs");
const path = require("node:path");
const { getTarget } = require("@vscode/vsce-sign/src/target.js");

const target = getTarget(process.platform, process.arch);
if (!target) throw new Error(`No VS Code signer for ${process.platform}/${process.arch}`);
const name = process.platform === "win32" ? "vsce-sign.exe" : "vsce-sign";
const source = require.resolve(`@vscode/vsce-sign-${target}/bin/${name}`);
const output = path.join(path.dirname(require.resolve("@vscode/vsce-sign/package.json")), "bin");
fs.mkdirSync(output, { recursive: true });
const destination = path.join(output, name);
fs.copyFileSync(source, destination);
if (process.platform !== "win32") fs.chmodSync(destination, 0o755);
