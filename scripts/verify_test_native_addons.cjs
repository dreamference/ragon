"use strict";

const fs = require("node:fs");
const path = require("node:path");
const { createRequire } = require("node:module");
const { spawnSync } = require("node:child_process");

const LOAD_CONFIRMED = "P7-NATIVE-ADDON-LOADED";
// @electron/rebuild 4.2.1 invokes node-gyp to rebuild other packages and ships no native addon.
const electronRebuildIntegrity =
  "sha512-IS4pG3BysRrCLJ8xTAfvg+IQDbiUoAzdJy2SfjcYKnLDy5DpCdjnPdhS5Zf5UMfrkB24xu0KC+TqcOxg+eG+6w==";
const buildDependencies = ["node-gyp", "prebuild-install", "node-pre-gyp", "@mapbox/node-pre-gyp"];

function inside(parent, child) {
  const relative = path.relative(parent, child);
  return relative !== ".." && !relative.startsWith(".." + path.sep) && !path.isAbsolute(relative);
}

function active(list = [], value) {
  const choices = typeof list === "string" ? [list] : list;
  const includes = choices.filter((choice) => !choice.startsWith("!"));
  return !choices.includes("!" + value)
    && (includes.length === 0 || includes.includes(value) || includes.includes("any"));
}

function nativeAddon(directory, manifest, location, entry) {
  if (manifest.gypfile === true || fs.existsSync(path.join(directory, "binding.gyp"))) {
    return true;
  }
  if (location === "node_modules/@electron/rebuild" && manifest.name === "@electron/rebuild"
      && entry.integrity === electronRebuildIntegrity) {
    return false;
  }
  return buildDependencies.some((dependency) => Object.hasOwn(manifest.dependencies ?? {}, dependency));
}

function probe(root, expected, parent, identifier) {
  const requirePackage = createRequire(path.join(parent, "package.json"));
  if (!inside(expected, fs.realpathSync(requirePackage.resolve(identifier)))) {
    throw new Error("Node selected a different package");
  }

  let loaded = false;
  const dlopen = process.dlopen;
  process.dlopen = function (module, filename, ...args) {
    if (path.extname(filename) !== ".node" || !inside(root, fs.realpathSync(filename))) {
      throw new Error("Expected an installed .node file inside the project");
    }
    const result = dlopen.call(this, module, filename, ...args);
    loaded = true;
    return result;
  };

  requirePackage(identifier);
  if (!loaded) {
    throw new Error("The package entry point selected no loadable .node file");
  }
  process.stdout.write(LOAD_CONFIRMED + "\n");
}

function verify(root, platform) {
  const lock = JSON.parse(fs.readFileSync(path.join(root, "package-lock.json"), "utf8"));
  for (const [location, entry] of Object.entries(lock.packages)) {
    const segments = location.split("/");
    const modulesIndex = segments.lastIndexOf("node_modules");
    if (modulesIndex < 0 || entry.optional
        || !active(entry.os, process.platform) || !active(entry.cpu, process.arch)) {
      continue;
    }
    const directory = fs.realpathSync(path.resolve(root, location));
    if (!inside(root, directory)) {
      throw new Error("Installed package resolves outside the project: " + location);
    }
    const manifest = JSON.parse(fs.readFileSync(path.join(directory, "package.json"), "utf8"));
    if (!nativeAddon(directory, manifest, location, entry)
        || !active(manifest.os, process.platform) || !active(manifest.cpu, process.arch)) {
      continue;
    }

    const parent = path.resolve(root, ...segments.slice(0, modulesIndex));
    const identifier = segments.slice(modulesIndex + 1).join("/");
    const result = spawnSync(process.execPath, [
      "--permission", "--allow-addons", "--allow-fs-read=" + root,
      __filename, "probe", root, directory, parent, identifier,
    ], { encoding: "utf8", timeout: 30000, killSignal: "SIGKILL" });
    if (result.status !== 0 || !result.stdout?.split(/\r?\n/).includes(LOAD_CONFIRMED)) {
      const problem = result.error ?? result.signal ?? "No native load confirmation";
      process.stderr.write(result.stderr || String(problem) + "\n");
      process.stderr.write(
        "❌ Source compilation refused on test box (P7): npm package "
        + `'${manifest.name ?? identifier}@${manifest.version ?? entry.version}' `
        + `has no prebuilt binary for '${platform}'.\n`
      );
      return false;
    }
  }
  return true;
}

const [mode, root, ...args] = process.argv.slice(2);
if (mode === "probe") {
  probe(root, ...args);
} else {
  process.exitCode = verify(fs.realpathSync(root), args[0]) ? 0 : 1;
}
