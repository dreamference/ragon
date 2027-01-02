"""Read the version-one release rights inventory before acquiring credentials."""

import argparse
import os
import re
import stat
import sys
import tomllib
from pathlib import Path

DEFAULT = Path(__file__).resolve().parents[1] / ".github/workflows/release-rights.toml"
PACKAGES = {
    "image-write-gb10": "ghcr.io/dreamference/ragon-serve",
    "image-write-hip": "ghcr.io/dreamference/ragon-serve-hip",
}
# The night tries exactly the two hash-tag checks in the release publishing job.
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


# Every operation has one way to show its right. ``nt`` marks the actions that leave something
# public or lasting: they are never tried, and only their lesser evidence is read.
# An entry names the probe, its evidence and ``nt``.
PROOFS = {
    "read-contents": ("repository-read", "readable-repository", False),
    "read-draft-release": ("draft-read", "readable-draft", False),
    "read-published-releases": ("release-list", "readable-release-list", False),
    "read-runs": ("run-read", "readable-run", False),
    "read-pages": ("pages-read", "readable-pages-configuration", False),
    "create-draft": ("draft-create", "created-draft", False),
    "attach-draft-asset": ("draft-attach", "attached-asset", False),
    "edit-draft-notes": ("draft-edit", "edited-notes", False),
    "create-version-tag": ("tag-rules", "matching-tag-rules", True),
    "publish-release": ("publication-way", "checked-publication-way", True),
    "replace-release-assets": ("release-assets-read", "readable-release-assets", True),
    "put-existing-hash-tag": ("image-put", "pinned-manifest-readback", False),
    "put-version-tag": ("hash-tag-put", "written-hash-tag", True),
    "sign-checksums": ("local-signature", "verified-signature", False),
    "mint-provenance-identity": ("identity-claims", "validated-identity", False),
    "store-provenance": ("prior-attestation", "verified-prior-attestation", True),
    "write-tap-formula": ("tap-grant", "readable-tap-grant", True),
    "write-bucket-manifest": ("bucket-grant", "readable-bucket-grant", True),
    "publish-open-vsx": ("namespace-read", "namespace-membership", True),
    "publish-vs-marketplace": ("publisher-read", "publisher-access", True),
    "write-winget-fork": ("fork-grant", "readable-fork-grant", True),
    "open-winget-request": ("submission-read", "readable-prior-submission", True),
    "publish-jetbrains-plugin": ("plugin-read", "plugin-association", True),
    "verify-jetbrains-signer": ("signer-check", "approved-signer", False),
    "sign-jetbrains-plugin": ("plugin-signature", "verified-plugin-signature", False),
    "unlock-jetbrains-key": ("key-unlock", "unlocked-key", False),
    "sign-apple-binary": ("identity-signature", "verified-identity-signature", False),
    "import-apple-identity": ("identity-import", "imported-identity", False),
    "match-apple-team": ("team-match", "matching-team", False),
    "read-notary-history": ("notary-read", "readable-notary-history", False),
    "submit-notarization": ("prior-notarization", "accepted-prior-submission", True),
    "sign-windows-binary": ("windows-signature", "verified-windows-signature", False),
    "import-windows-certificate": ("certificate-import", "imported-certificate", False),
    "enter-environment": ("environment-entry", "entered-environment", False),
    "enter-pages-environment": ("environment-policy", "matching-environment-policy", True),
    "dispatch-workflow": ("dispatch-read", "dispatchable-workflow", True),
    "mint-pages-identity": ("pages-policy", "readable-pages-deployment", True),
    "deploy-pages": ("pages-deployment", "checked-pages-deployment", True),
    "use-run-artifacts": ("artifact-upload", "stored-artifact", False),
    "use-build-cache": ("cache-restore", "restored-cache-entry", True),
    "select-setting": ("setting", "effective-setting", False),
}
WORD = re.compile(r"[A-Za-z0-9][A-Za-z0-9._/-]{0,119}")
TEXT = re.compile(r"[!-~](?:[ -~]{0,158}[!-~])?")
# The closed vocabularies and shapes of a row, in the order they are judged.
SHAPES = {
    "id": re.compile(r"[a-z0-9]+(?:-[a-z0-9]+)*"),
    "workflow": re.compile(r"[a-z0-9][a-z0-9-]*\.ya?ml"),
    "job": WORD,
    "step": TEXT,
    "operation": WORD,
    "target": WORD,
    "credential": re.compile(r"[A-Z][A-Z0-9_]*"),
    "environment": WORD,
    "grantor": re.compile(
        "package-admin|workflow-maintainer|environment-admin|repository-admin|pages-admin"
    ),
    "grant_page": re.compile(
        "container-settings|workflow-permissions|environment-settings"
        "|actions-variables|actions-settings|pages-settings"
    ),
    "choice": TEXT,
    "when": re.compile("night(?:,candidate(?:,promotion)?)?"),
    "probe": WORD,
    "on_absence": re.compile("stop"),
    "evidence": WORD,
    "not_tried": re.compile("stop|accept"),
}
ACCEPT = "accept"
# One right is one of these tuples; a second row for it could hide the first one's result.
RIGHT = ("workflow", "job", "operation", "target", "credential", "environment")


class InventoryError(ValueError):
    """Fixed diagnostics, safe to display even for untrusted input."""


def read_bytes(path):
    """Read one regular file, without following a link."""
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as stream:
            if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
                raise InventoryError("regular file required")
            return stream.read()
    except OSError:
        raise InventoryError("unreadable inventory file") from None


def _document(raw):
    try:
        return tomllib.loads(raw.decode("utf-8"))
    except UnicodeError:
        raise InventoryError("invalid inventory text") from None
    except (ValueError, RecursionError):
        raise InventoryError("invalid TOML syntax") from None


def _check_row(row):
    if not isinstance(row, dict) or row.keys() != SHAPES.keys() | {"human"}:
        raise InventoryError("invalid right fields")
    for field, shape in SHAPES.items():
        if not isinstance(row[field], str) or not shape.fullmatch(row[field]):
            raise InventoryError("invalid " + field)
    if type(row["human"]) is not bool:
        raise InventoryError("invalid human")


def _check_image(row):
    """Hold the hash-tag rows of the publishing job to the exact right that the night tries."""
    key = row["id"]
    place = ("workflow", "job", "operation")
    if key not in PACKAGES:
        if all(row[field] == IMAGE[field] for field in place):
            raise InventoryError("unknown right id")
        return
    if row["target"] != PACKAGES[key]:
        raise InventoryError("wrong package target")
    # How a right is shown is judged for every row alike, by its operation.
    for field, expected in IMAGE.items():
        if field not in {"probe", "evidence", "not_tried"} and row[field] != expected:
            raise InventoryError("invalid " + field)


def _check_proof(row):
    probe, evidence, nt = PROOFS.get(row["operation"], (None, None, False))
    for field, expected in (("probe", probe), ("evidence", evidence)):
        if row[field] != expected:
            raise InventoryError("invalid " + field)
    if row["not_tried"] == ACCEPT and not nt:
        raise InventoryError("invalid not_tried")


def grant_page(row):
    """Resolve the container-settings page of a validated inventory row."""
    package = row["target"].rsplit("/", 1)[1]
    return f"https://github.com/orgs/dreamference/packages/container/{package}/settings"


def both_images(rows):
    """Refuse a list that lacks one of the two rows that the night tries."""
    if not rows.keys() >= PACKAGES.keys():
        raise InventoryError("incomplete package inventory")


def entries(raw, *checks):
    """Return every row of the list's bytes by id, for each command that reads the list.

    The image rows are judged here, so no reader can take a list that another one refuses for
    them. ``checks`` judge each row as well, in file order.
    """
    data = _document(raw)
    if data.keys() != {"version", "right"} or not isinstance(data["right"], list):
        raise InventoryError("invalid inventory fields")
    if type(data["version"]) is not int or data["version"] != 1:
        raise InventoryError("unknown inventory version")
    rows, seen = {}, set()
    for row in data["right"]:
        _check_row(row)
        if row["id"] in rows:
            raise InventoryError("duplicate right id")
        for check in (_check_image, *checks):
            check(row)
        right = tuple(row[field] for field in RIGHT)
        if right in seen:
            raise InventoryError("duplicate right")
        seen.add(right)
        rows[row["id"]] = row
    return rows


def load(path=DEFAULT):
    """Check the whole list and return its two image rows, the ones that the night tries."""
    rows = entries(read_bytes(path), _check_proof)
    both_images(rows)
    return {key: rows[key] for key in PACKAGES}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("manifest", type=Path, nargs="?", default=DEFAULT)
    try:
        load(parser.parse_args().manifest)
    except InventoryError as error:
        sys.stderr.write(f"{error}\n")
        sys.exit(2)
