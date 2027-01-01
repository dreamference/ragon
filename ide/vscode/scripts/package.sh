#!/usr/bin/env bash
# Packs the extension into one .vsix in ide/vscode and gates it with the T4 bundle test
# (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md, row I11). `npm run package` runs this.
#
# RAGON_VERSION supplies the Ragon release for the asset filename and session checks. The store
# needs a separate three-part version, calculated below without rewriting package.json. Without
# RAGON_VERSION the manifest's version is used. Only one .vsix is left in the folder: the bundle
# test refuses to pick one of several.
#
# The package has no runtime dependencies (the bundle test holds it to that), no repository field
# (vsce would write links into its manifest) and no licence file of its own: the extension is the
# repository's code under the repository's licence, named in the manifest.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$here"

manifest_version="$(node -p 'require("./package.json").version')"
version="${RAGON_VERSION:-$manifest_version}"
version="${version#v}"
# The prerelease tail is dot-separated alphanumeric identifiers, none empty: the same rule as
# is_valid_release_version in ragon-rs/src/ide_install.rs (`1.2.3-..` and `1.2.3-a-b` are refused).
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(\.[0-9]+)?(-[0-9A-Za-z]+(\.[0-9A-Za-z]+)*)?$ ]]; then
  echo "❌ not a release version: $version" >&2
  exit 1
fi
package_version="$manifest_version"
if [[ -n "${RAGON_VERSION:-}" ]]; then
  # Each X.Y.Z release gets 1,000 ordered store versions. Slot 0 is the three-part release;
  # X.Y.Z.P uses slot P+1 (including an explicit .0). Start at (Z+1)*1000 to upgrade existing
  # installs whose store version used Z directly. Keep the prerelease suffix for sideloads.
  if [[ ! "$version" =~ ^([0-9]+\.[0-9]+)\.(0|[1-9][0-9]{0,11})(\.(0|[1-9][0-9]{0,2}))?(-.*)?$ ]]; then
    echo "❌ cannot map release $version to a store version: expected a canonical release with a third component of at most 12 digits and a revision of 0–998" >&2
    exit 1
  fi
  series="${BASH_REMATCH[1]}"
  train="${BASH_REMATCH[2]}"
  revision="${BASH_REMATCH[4]}"
  suffix="${BASH_REMATCH[5]}"
  store_patch=$(( (train + 1) * 1000 ))
  if [[ -n "$revision" ]]; then
    if (( revision > 998 )); then
      echo "❌ cannot map release $version to a store version: revision must be 0–998" >&2
      exit 1
    fi
    store_patch=$(( store_patch + revision + 1 ))
  fi
  package_version="$series.$store_patch$suffix"
fi
out="ragon-vscode-$version.vsix"

if [[ ! -x node_modules/.bin/tsc || ! -x node_modules/.bin/vsce || ! -x node_modules/.bin/esbuild ]]; then
  echo "❌ the build tools are not installed: run npm ci --ignore-scripts in $here first" >&2
  exit 1
fi

if [[ ! -f ../../desktop/ui/node_modules/vite/bin/vite.js ]]; then
  echo "❌ the panel's build tools are not installed: run npm ci --ignore-scripts in desktop/ui first" >&2
  exit 1
fi

rm -f -- ./*.vsix
rm -rf dist
# Use the same entry point as the editor tests, including the audited standalone socket module.
npm run build
printf '%s\n' "$version" > dist/release-version.txt
# Never pack the page without its panel: the build makes it, and the bundle test reads it in the archive.
node scripts/panel.mjs --check

args=(package --out "$out" --no-dependencies --skip-license --allow-missing-repository)
if [[ "$package_version" != "$manifest_version" ]]; then
  args+=("$package_version" --no-update-package-json --no-git-tag-version)
fi
npx --no-install vsce "${args[@]}"

# The gate: the whole suite with the bundle test reading this archive, not the staged files.
RAGON_PACKAGED_RELEASE="$version" RAGON_VSIX="$here/$out" npx --no-install vitest run

echo "✅ $out"
