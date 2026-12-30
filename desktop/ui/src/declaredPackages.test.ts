// @vitest-environment node
// The page is built where only desktop/ui's own packages are installed, and its type check follows its
// imports into desktop/electron and desktop/shared. A package that only those declare is found on a
// developer's machine and missing in a clean checkout, so what is declared is compared, not what is installed.
import { readFileSync } from "node:fs";
import { isBuiltin } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { expect, it } from "vitest";

const ui = fileURLToPath(new URL("..", import.meta.url));
const desktop = path.dirname(path.resolve(ui));

it("reaches only packages that desktop/ui declares", () => {
  const manifest = JSON.parse(readFileSync(path.join(ui, "package.json"), "utf8"));
  const declared = new Set(Object.keys({ ...manifest.dependencies, ...manifest.devDependencies }));
  const config = path.join(ui, "tsconfig.json");
  const { options, fileNames } = ts.parseJsonConfigFileContent(ts.readConfigFile(config, ts.sys.readFile).config, ts.sys, ui);

  const reached = new Set(fileNames.map(file => path.resolve(file)));
  const undeclared: string[] = [];
  for (const file of reached) {
    for (const { fileName: name } of ts.preProcessFile(readFileSync(file, "utf8")).importedFiles) {
      if (name.startsWith(".")) {
        const found = ts.resolveModuleName(name, file, options, ts.sys).resolvedModule?.resolvedFileName;
        if (found && /\.tsx?$/.test(found)) reached.add(path.resolve(found));
      } else if (!isBuiltin(name)) {
        const owner = name.split("/").slice(0, name.startsWith("@") ? 2 : 1).join("/");
        if (!declared.has(owner)) undeclared.push(`${path.relative(desktop, file).split(path.sep).join("/")}: ${owner}`);
      }
    }
  }

  // The walk did leave desktop/ui.
  expect(reached).toContain(path.join(desktop, "electron", "src", "git.ts"));
  expect(reached).toContain(path.join(desktop, "shared", "server.ts"));
  expect(undeclared).toEqual([]);
}, 30_000);
