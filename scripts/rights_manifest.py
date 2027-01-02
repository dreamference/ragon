"""Read the version-one release rights inventory before acquiring credentials."""

import argparse
import os
import stat
import sys
import tomllib
from pathlib import Path

DEFAULT = Path(__file__).resolve().parents[1] / ".github/workflows/release-rights.toml"
PACKAGES = {
    "image-write-gb10": "ghcr.io/dreamference/ragon-serve",
    "image-write-hip": "ghcr.io/dreamference/ragon-serve-hip",
}
# Wave one admits only the two hash-tag checks in the release publishing job.
IMAGE = {
    "workflow": "release-promote.yml",
    "job": "publish",
    "step": "Verify the image pins and hash tags",
    "operation": "put-existing-hash-tag",
    "credential": "GITHUB_TOKEN",
    "environment": "release",
    "grantor": "package-admin",
    "grant_page": "container-settings",
    "choice": "Manage Actions access: workflow repository: Write",
    "when": "night,candidate,promotion",
    "probe": "image-put",
    "on_absence": "stop",
    "evidence": "pinned-manifest-readback",
    "not_tried": "stop",
    "human": True,
}


class InventoryError(ValueError):
    """Fixed diagnostics, safe to display even for untrusted input."""


def _document(path):
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as stream:
            if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
                raise InventoryError("regular file required")
            data = tomllib.load(stream)
    except OSError:
        raise InventoryError("unreadable inventory file") from None
    except UnicodeError:
        raise InventoryError("invalid inventory text") from None
    except InventoryError:
        raise
    except (ValueError, RecursionError):
        raise InventoryError("invalid TOML syntax") from None
    return data


def _row_id(row, rows):
    if not isinstance(row, dict) or row.keys() != IMAGE.keys() | {"id", "target"}:
        raise InventoryError("invalid right fields")
    key = row["id"]
    if not isinstance(key, str) or key not in PACKAGES:
        raise InventoryError("unknown right id")
    if key in rows:
        raise InventoryError("duplicate right id")
    if row["target"] != PACKAGES[key]:
        raise InventoryError("wrong package target")
    for field, expected in IMAGE.items():
        value = row[field]
        if type(value) is not type(expected) or value != expected:
            raise InventoryError("invalid " + field)
    return key


def grant_page(row):
    """Resolve the container-settings page of a validated inventory row."""
    package = row["target"].rsplit("/", 1)[1]
    return f"https://github.com/orgs/dreamference/packages/container/{package}/settings"


def load(path=DEFAULT):
    """Return all required rights keyed by their verified symbolic names."""
    data = _document(path)
    if data.keys() != {"version", "right"} or not isinstance(data["right"], list):
        raise InventoryError("invalid inventory fields")
    if type(data["version"]) is not int or data["version"] != 1:
        raise InventoryError("unknown inventory version")
    rows = {}
    for row in data["right"]:
        key = _row_id(row, rows)
        rows[key] = row
    if rows.keys() != PACKAGES.keys():
        raise InventoryError("incomplete package inventory")
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("manifest", type=Path, nargs="?", default=DEFAULT)
    try:
        load(parser.parse_args().manifest)
    except InventoryError as error:
        sys.stderr.write(f"{error}\n")
        sys.exit(2)
