#!/usr/bin/env python3
"""Lint and package the Firefox extension (row BX1): ``build_firefox_extension.py [--out DIR]``.

The lint is the extension's permission and code policy as a gate: a manifest or a source file
that widens it fails the build (fail closed). The package is a deterministic zip (sorted names,
fixed timestamps), so the same tree always gives the same hash. There is no build step, so the
zip is also the source a store reviewer reads. Nothing is submitted anywhere.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent / "browser-extension" / "firefox"
ALLOWED_PERMISSIONS = {"tabs", "scripting", "storage"}
ALLOWED_HOSTS = {"http://*/*", "https://*/*"}
PACKAGED = ("manifest.json", "src", "popup", "icons")
FORBIDDEN_MANIFEST_KEYS = (
    "content_scripts", "web_accessible_resources", "externally_connectable", "optional_permissions",
    "devtools_page", "chrome_url_overrides", "omnibox", "sidebar_action", "options_ui",
    "commands", "declarative_net_request", "user_scripts", "background_page",
)
# patterns that must not appear in shipped code: dynamic code, remote code, HTML injection,
# network other than the one WebSocket, and reading what the extension must never read.
FORBIDDEN_CODE = {
    r"\beval\s*\(": "eval",
    r"\bnew\s+Function\b": "Function constructor",
    r"\bimport\s*\(": "dynamic import",
    r"\binnerHTML\b|\bouterHTML\b|insertAdjacentHTML|document\.write": "HTML injection",
    r"\bfetch\s*\(|XMLHttpRequest|sendBeacon|EventSource": "network other than the bridge",
    r"https?://": "a remote url",
    r"\bbrowser\.(cookies|history|downloads|webRequest|nativeMessaging|bookmarks|management|clipboard)\b": "a forbidden API",
    r"\bsetTimeout\s*\(\s*['\"`]|\bsetInterval\s*\(\s*['\"`]": "string timer",
    r"\blocalStorage\b|\bindexedDB\b|\bstorage\.(local|sync)\b.*(code|token|secret)": "persisting the secret",
}
REQUIRED_CSP = (
    "default-src 'none'; script-src 'self'; style-src 'self'; connect-src ws://127.0.0.1:*; "
    "img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
)


def lint(root: Path = ROOT) -> list[str]:
    problems: list[str] = []
    manifest = json.loads((root / "manifest.json").read_text())
    listing = json.loads((root / "listing" / "listing.json").read_text())
    if manifest.get("manifest_version") != 3:
        problems.append("manifest_version must be 3")
    if set(manifest.get("permissions", [])) != ALLOWED_PERMISSIONS:
        problems.append(f"permissions must be exactly {sorted(ALLOWED_PERMISSIONS)}")
    if set(manifest.get("host_permissions", [])) != ALLOWED_HOSTS:
        problems.append(f"host_permissions must be exactly {sorted(ALLOWED_HOSTS)}")
    for key in FORBIDDEN_MANIFEST_KEYS:
        if key in manifest:
            problems.append(f"manifest key {key} is not allowed")
    csp = manifest.get("content_security_policy", {}).get("extension_pages")
    if csp != REQUIRED_CSP:
        problems.append("content_security_policy.extension_pages differs from the required one")
    gecko = manifest.get("browser_specific_settings", {}).get("gecko", {})
    if not gecko.get("id"):
        problems.append("gecko id missing")
    if gecko.get("data_collection_permissions", {}).get("required") != ["none"]:
        problems.append("data_collection_permissions.required must be [\"none\"]")
    if manifest.get("version") != listing.get("version"):
        problems.append("manifest and listing versions differ")
    if listing.get("data_collection") != "none":
        problems.append("listing must state data_collection none")
    declared = set(listing.get("permissions", {}))
    needed = ALLOWED_PERMISSIONS | {", ".join(sorted(ALLOWED_HOSTS))}
    if declared != needed:
        problems.append("listing must justify every permission and nothing else")
    if len(listing.get("summary", "")) > 250:
        problems.append("listing summary over 250 characters")
    if not (root / "listing" / "PRIVACY.md").is_file():
        problems.append("PRIVACY.md missing")
    for script in manifest.get("background", {}).get("scripts", []):
        if not (root / script).is_file():
            problems.append(f"background script {script} missing")
    for rel in (manifest.get("action", {}).get("default_popup"), *manifest.get("icons", {}).values()):
        if rel and not (root / rel).is_file():
            problems.append(f"{rel} missing")
    for name in PACKAGED[1:]:
        for path in sorted((root / name).rglob("*")):
            if path.suffix not in {".js", ".mjs", ".html", ".css"}:
                continue
            text = path.read_text()
            rel = path.relative_to(root)
            for pattern, what in FORBIDDEN_CODE.items():
                if re.search(pattern, text):
                    problems.append(f"{rel}: {what}")
            if path.suffix == ".html" and re.search(r"<script(?![^>]*\bsrc=)|\son\w+\s*=|javascript:", text):
                problems.append(f"{rel}: inline script")
    return problems


def build(out: Path, root: Path = ROOT) -> tuple[Path, str]:
    problems = lint(root)
    if problems:
        raise SystemExit("lint failed:\n  " + "\n  ".join(problems))
    version = json.loads((root / "manifest.json").read_text())["version"]
    files: list[Path] = []
    for name in PACKAGED:
        base = root / name
        files += [base] if base.is_file() else sorted(p for p in base.rglob("*") if p.is_file())
    out.mkdir(parents=True, exist_ok=True)
    target = out / f"ragon-browser-bridge-{version}.zip"
    with zipfile.ZipFile(target, "w", zipfile.ZIP_DEFLATED) as z:
        for path in files:
            info = zipfile.ZipInfo(path.relative_to(root).as_posix(), date_time=(1980, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            z.writestr(info, path.read_bytes())
    return target, hashlib.sha256(target.read_bytes()).hexdigest()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", type=Path, default=Path("dist"))
    ap.add_argument("--lint-only", action="store_true")
    args = ap.parse_args()
    if args.lint_only:
        problems = lint()
        print("\n".join(problems) or "lint ok")
        return 1 if problems else 0
    target, digest = build(args.out)
    print(f"{target} sha256={digest}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
