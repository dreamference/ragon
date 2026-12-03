"""Acknowledge installed packages using metadata from the desk bundle only."""

import json
import re
from importlib.metadata import distributions
from pathlib import Path

REFUSAL = (
    "This package is not part of Ragon's desk tools. "
    "Ask the user to run `ragon desk add <package>`."
)
PYTHON_NAME = r"[a-zA-Z0-9](?:[a-zA-Z0-9._-]*[a-zA-Z0-9])?"
PYTHON_REQUIREMENT = re.compile(
    rf"{PYTHON_NAME}(?: *(?:===|==|!=|~=|<=|>=|<|>) *[a-zA-Z0-9!+.*_-]+"
    r"(?: *, *(?:===|==|!=|~=|<=|>=|<|>) *[a-zA-Z0-9!+.*_-]+)*)?"
)
NODE_PART = r"[a-z0-9][a-z0-9._-]*"
NODE_NAME = rf"(?:@{NODE_PART}/)?{NODE_PART}"
NODE_REQUIREMENT = re.compile(rf"({NODE_NAME})(?:@([0-9][a-zA-Z0-9.+-]*))?")


def python_packages(args: list[str], sites: list[Path]) -> list[str] | None:
    """Resolve plain names and version constraints without loading project code."""
    if not args or not all(PYTHON_REQUIREMENT.fullmatch(arg) for arg in args):
        return None

    from packaging.requirements import InvalidRequirement, Requirement
    from packaging.utils import canonicalize_name
    from packaging.version import InvalidVersion

    installed = {}
    for dist in distributions(path=sites):
        name = dist.metadata.get("Name")
        if name and dist.version:
            installed.setdefault(canonicalize_name(name), dist.version)

    satisfied = []
    for arg in args:
        try:
            requirement = Requirement(arg)
            version = installed.get(canonicalize_name(requirement.name))
            if version is None or (
                requirement.specifier and not requirement.specifier.contains(version)
            ):
                return None
        except (InvalidRequirement, InvalidVersion):
            return None
        satisfied.append(f"Requirement already satisfied: {requirement.name} ({version})")

    return satisfied


def node_package(arg: str, modules: Path) -> tuple[Path, dict] | None:
    """Read a bundled package's manifest without invoking Node or npm."""
    match = NODE_REQUIREMENT.fullmatch(arg)
    if not match:
        return None
    name, version = match.groups()
    package = (modules / name).resolve()
    if not package.is_relative_to(modules):
        return None
    manifest = (package / "package.json").resolve()
    if not manifest.is_relative_to(package):
        return None
    try:
        metadata = json.loads(manifest.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    if not isinstance(metadata, dict) or metadata.get("name") != name:
        return None
    if version is not None and metadata.get("version") != version:
        return None
    return package, metadata


def node_entrypoint(arg: str, modules: Path) -> Path | None:
    """Find the declared local command for npx's package form."""
    found = node_package(arg, modules)
    if found is None:
        return None
    directory, metadata = found
    name = metadata["name"].rsplit("/", 1)[-1]
    entry = metadata.get("bin")
    if isinstance(entry, dict):
        entry = entry.get(name)
    if not isinstance(entry, str):
        return None
    script = (directory / entry).resolve()
    if not script.is_relative_to(directory) or not script.is_file():
        return None
    return script
