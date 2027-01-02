"""Compare the release rights list with the workflow files, and judge one job's read answers.

``inventory`` derives every right from the workflow files and compares it with the list in both
directions. ``check`` judges the answers that one job's reads gave. Both only read, ask no service,
and print one JSON object made of row ids and fixed words: never a value, never a service's text.
"""

import argparse
import hashlib
import itertools
import json
import os
import re
import sys
from collections import Counter
from contextlib import contextmanager
from pathlib import Path
from typing import NamedTuple, NoReturn

import rights_manifest as manifest

WORKFLOWS = Path(".github/workflows")
NONE = "none"
JOB_LEVEL = "(job)"
TOKEN = "GITHUB_TOKEN"
ID_TOKEN = "ACTIONS_ID_TOKEN_REQUEST_TOKEN"
RUNTIME = "ACTIONS_RUNTIME_TOKEN"
PAGES = "github-pages"
SUMS = "SHA256SUMS"
REPOSITORY = "repository"
RELEASES = "releases"
READ = "read"
WRITE = "write"
CONTENTS = "contents"
USES = "uses"
STEPS = "steps"
PERMISSIONS = "permissions"
ON = "on"
ANY = {"every": "scope"}
MERGE = "<<"
MATRIX = "matrix"
INPUTS = "inputs"
IF = "if"
RUN = "run"
PART = "."
COMPOSITE = "composite"
READ_CONTENTS = "read-contents"
EMPTY = (False, "")
EITHER = "||"
ENTER = "enter-environment"
ENTER_PAGES = "enter-pages-environment"
SETTING = "select-setting"
CHECK = "check"
RUNNABLE = "workflow_call"
MAX_EVIDENCE = 1024 * 1024
MAX_SETTING = 65536

# The workflows a release runs, or that repair or repeat a part of one by hand.
RELEASE = (
    "release.yml",
    "release-candidate.yml",
    "release-promote.yml",
    "release-on-green.yml",
    "release-check-suites.yml",
    "resign-sources.yml",
    "docs.yml",
    "ide-extension.yml",
    "jetbrains-plugin.yml",
    "build-clients.yml",
    "mac-preview.yml",
    "windows.yml",
    "launcher-macos.yml",
)
APPLE = (
    "APPLE_DEVELOPER_ID_P12",
    "APPLE_DEVELOPER_ID_P12_PASSWORD",
    "APPLE_TEAM_ID",
    "APPLE_API_KEY_ID",
    "APPLE_API_ISSUER_ID",
    "APPLE_API_KEY_P8",
)
# Workflows outside the list, job by job: every permission, secret, token, action and call, with its
# number over all runs of the job's matrix, and the programs that run beside a credential (``run``).
# The list and the files must agree in both directions, so no room for one more stays behind. A
# secret, environment or write permission in a file named nowhere is refused until it is placed.
COUNTED = {
    "cla.yml": {
        "cla": (
            "write actions, write contents, write pull-requests, write statuses, token, use "
            "contributor-assistant/github-action"
        ),
    },
    "release-rights.yml": {
        "check": (
            "read contents, read actions, read packages, token, use actions/checkout, use "
            "actions/upload-artifact, run x2"
        ),
        "try": (
            "read contents, read actions, write packages, token, env release, use "
            "actions/checkout, use actions/upload-artifact, run"
        ),
    },
    "windows-qa.yml": {
        "gate": (
            "read contents, read actions, token, run x2, call gh run list, call gh release list"
        ),
        "python": "read contents x7, use actions/checkout x7, use actions/setup-python x7",
        "desktop": "read contents x3, use actions/checkout x3, use actions/setup-node x3",
        "install": "read contents, token, use actions/checkout, run x2",
        "launcher": (
            "read contents, use actions/checkout, use actions/setup-python, use "
            "dtolnay/rust-toolchain, use ./codex/.github/actions/setup-msvc-env, use "
            "actions/setup-node"
        ),
        "launcher-tests": (
            "read contents x3, use actions/checkout x3, use actions/setup-python x3, use "
            "dtolnay/rust-toolchain x3, use ./codex/.github/actions/setup-msvc-env x3, use "
            "actions/setup-node x3"
        ),
        "box-proofs": (
            "read contents, use actions/checkout, use actions/setup-python, use "
            "dtolnay/rust-toolchain, use ./codex/.github/actions/setup-msvc-env"
        ),
        "report": (
            "read actions, write issues, token, run, call gh issue list, call gh issue close, "
            "call gh api, call gh issue edit, call gh issue comment, call gh issue create"
        ),
    },
    "adapter-sign.yml": {
        "sign": (
            "write contents, write pull-requests, write id-token, write attestations, env "
            "release, token, secret HF_ADAPTER_TOKEN x3, secret RELEASE_SIGNING_KEY, use "
            "actions/checkout, use actions/setup-python, run x6, use "
            "actions/attest-build-provenance, call git push, call gh pr create"
        ),
        "scratch": (
            "read contents, write id-token, write attestations, env adapter-scratch, secret "
            "HF_ADAPTER_SCRATCH_TOKEN x4, use actions/checkout, use actions/setup-python, run "
            "x5, use actions/attest-build-provenance"
        ),
    },
    "forge-mac.yml": {
        "build": (
            "read contents, use actions/checkout, use actions/setup-node, use "
            "actions/upload-artifact"
        ),
        "conformance": "read contents, use actions/checkout, use actions/download-artifact",
        "sign": (
            "read contents, env release, secret APPLE_DEVELOPER_ID_P12 x2, secret "
            "APPLE_DEVELOPER_ID_P12_PASSWORD x2, secret APPLE_TEAM_ID x3, secret "
            "APPLE_API_KEY_ID x2, secret APPLE_API_ISSUER_ID x2, secret APPLE_API_KEY_P8 x2, "
            "use actions/checkout, use actions/download-artifact, run x5, use "
            "actions/upload-artifact"
        ),
    },
    "release-dry-run.yml": {
        "gate": "read contents, read actions, use actions/checkout",
        "build/test": "read contents, read actions, use actions/checkout, use actions/setup-python",
        "build/release-note-row": (
            "read contents x20, read actions x20, use actions/checkout x20, use "
            "actions/upload-artifact x20"
        ),
        "build/python-dist": (
            "read contents, read actions, use actions/checkout, use actions/setup-python, use "
            "actions/download-artifact, use actions/upload-artifact"
        ),
        "build/python-node-wheel": (
            "read contents x4, read actions x4, use actions/checkout x4, use actions/setup-python "
            "x4, use actions/download-artifact x4"
        ),
        "build/desktop": (
            "read contents x2, read actions x2, use actions/checkout x2, use "
            "actions/download-artifact x2, use actions/setup-node x2, use actions/setup-python "
            "x10, use actions/upload-artifact x2"
        ),
        "build/messengers-e2e": (
            "read contents, use actions/checkout, use actions/setup-python, use "
            "dtolnay/rust-toolchain, use actions/cache"
        ),
        "build/ragon": (
            "read contents, read actions, use actions/checkout, use actions/setup-python, use "
            "actions/cache x2, use actions/setup-node, call curl x5, use "
            "actions/upload-artifact x2"
        ),
        "build/ragon-crates": (
            "read contents, read actions, use actions/checkout, use actions/setup-python, use "
            "actions/cache x2, use actions/setup-node"
        ),
        "build/web-account-e2e": (
            "read contents, use actions/checkout, use actions/download-artifact, use "
            "actions/setup-python, use actions/setup-node"
        ),
        "build/ide-extension/vsix": (
            "read contents, read actions, use actions/checkout, use actions/setup-node, call "
            "curl, use actions/upload-artifact"
        ),
        "build/windows/engine-runner-required": "read contents",
        "build/windows/tools": (
            "read contents x2, use actions/checkout x2, use dtolnay/rust-toolchain x2"
        ),
        "build/windows/ragon": (
            "read contents x2, token x2, run x38, use actions/checkout x2, use "
            "actions/setup-python x2, use dtolnay/rust-toolchain x2, use "
            "./codex/.github/actions/setup-msvc-env x2, use actions/setup-node x2, use "
            "actions/upload-artifact x2"
        ),
        "build/windows/checks": (
            "read contents x2, use actions/checkout x2, use actions/setup-python x2, use "
            "actions/download-artifact x2, call curl x6"
        ),
        "build/windows/engine": (
            "read contents, use actions/checkout, use actions/setup-python, use "
            "actions/upload-artifact"
        ),
        "build/windows/sidecars/forge": (
            "read contents, use actions/checkout, use actions/setup-node, use "
            "actions/upload-artifact"
        ),
        "build/windows/sidecars/voice": (
            "read contents, use actions/checkout, use actions/upload-artifact"
        ),
        "build/windows/sidecars/programs": (
            "read contents, use actions/checkout, use actions/upload-artifact"
        ),
        "build/windows/sidecars/archive": (
            "read contents, use actions/checkout, use actions/setup-python, use "
            "actions/download-artifact, use actions/upload-artifact"
        ),
        "build/windows/desktop": (
            "read contents x2, use actions/checkout x2, use actions/download-artifact x2, use "
            "actions/setup-node x2, use actions/setup-python x2, use actions/upload-artifact x2"
        ),
        "build/windows/supervisor-drills": (
            "read contents, use actions/checkout, use dtolnay/rust-toolchain"
        ),
        "build/windows/fit-check": "read contents, use actions/checkout",
        "build/ragon-clients/build": (
            "read contents x3, use actions/checkout x3, use actions/setup-python x3, use "
            "actions/cache x3, use actions/setup-node x3, call curl x30, use "
            "actions/upload-artifact x3"
        ),
        "build/ragon-clients/homebrew": (
            "read contents x2, use actions/checkout x2, use actions/setup-python x2, use "
            "actions/download-artifact x2"
        ),
        "build/mac-engine/pin": "read contents, use actions/checkout",
        "build/mac-engine/build": (
            "read contents, use actions/checkout x2, use actions/upload-artifact"
        ),
        "build/mac-engine/sign": (
            "read contents, use actions/checkout, use actions/download-artifact, use "
            "actions/upload-artifact"
        ),
        "build/mac-engine/start": (
            "read contents, use actions/checkout, use actions/download-artifact"
        ),
        "build/mac-engine/image-daemon": (
            "read contents, use actions/checkout, use actions/setup-python, use "
            "actions/download-artifact"
        ),
        "build/desk-bundles/windows-runtime": "read contents, use actions/upload-artifact",
        "build/desk-bundles/bundle": (
            "read contents x5, use actions/checkout x5, use actions/setup-python x5, use "
            "actions/setup-node x5, use actions/download-artifact x5, use actions/upload-artifact "
            "x5"
        ),
        "build/desktop-mac": (
            "read contents x2, read actions x2, token x2, use actions/checkout x2, run x38, use "
            "actions/download-artifact x2, call gh api x4, call gh run download x2, use "
            "actions/setup-node x2, use actions/setup-python x2, use actions/upload-artifact x2"
        ),
        "build/desktop-stop-revert-mac": (
            "read contents, read actions, use actions/checkout, use actions/setup-node, use "
            "actions/download-artifact"
        ),
        "build/desktop-stop-revert-windows": (
            "read contents, read actions, use actions/checkout, use actions/setup-node, use "
            "actions/download-artifact"
        ),
        "build/desktop-remote-awake": (
            "read contents x2, use actions/checkout x2, use actions/setup-node x2"
        ),
        "build/required-jobs": "read contents, read actions, token, run x2, use actions/checkout",
        "e2e-remote": (
            "read contents, read actions, use actions/checkout, use actions/setup-python, use "
            "actions/download-artifact"
        ),
        "codex-tests": "read contents, use actions/checkout, use actions/setup-python",
        "rust-lint/select/select": "read contents, token, run",
        "rust-lint/lint": (
            "read contents x4, use actions/checkout x4, use dtolnay/rust-toolchain x4, use "
            "actions/cache x4"
        ),
        "rust-lint/lint-watchdog": "read contents, use actions/checkout, use dtolnay/rust-toolchain",
        "search-service-conformance/select/select": "read contents, token, run",
        "search-service-conformance/conformance": (
            "read contents, use actions/checkout, use actions/setup-python"
        ),
        "desk-macos/select/select": "read contents, token, run",
        "desk-macos/desk": "read contents, use actions/checkout",
        "launcher-macos/select/select": "read contents, token, run",
        "launcher-macos/launcher": (
            "read contents, use actions/checkout, use actions/setup-python, use actions/cache"
        ),
        "suites/live-sidecars/select/select": "read contents, token, run",
        "suites/live-sidecars/conformance": (
            "read contents, use actions/checkout, use actions/setup-python"
        ),
        "suites/suites": (
            "read contents, read actions, token x2, use actions/checkout, run x13, use "
            "actions/download-artifact x2, call curl"
        ),
        "suites/not-armed": "read contents, read actions",
        "suites/required-suites": "read contents, read actions",
        "report": (
            "read actions, write issues, token, run, call gh issue list, call gh issue close, "
            "call gh api, call gh issue edit, call gh issue comment, call gh issue create"
        ),
        "attest": (
            "read actions, read contents, write id-token, write attestations, use "
            "actions/download-artifact, run, use actions/attest-build-provenance, use "
            "actions/upload-artifact"
        ),
    },
}
# What each secret is for. A secret named nowhere here is a use nobody placed.
SECRETS = {
    "RELEASE_SIGNING_KEY": (("sign-checksums", SUMS),),
    "HOMEBREW_TAP_TOKEN": (("write-tap-formula", "dreamference/homebrew-tap"),),
    "SCOOP_BUCKET_TOKEN": (("write-bucket-manifest", "dreamference/scoop-bucket"),),
    "OVSX_PAT": (("publish-open-vsx", "dreamference"),),
    "VSCE_PAT": (("publish-vs-marketplace", "dreamference"),),
    "WINGET_TOKEN": (
        ("write-winget-fork", "WINGET_FORK"),
        ("open-winget-request", "microsoft/winget-pkgs"),
    ),
    "JETBRAINS_MARKETPLACE_TOKEN": (("publish-jetbrains-plugin", "jetbrains-marketplace"),),
    "JETBRAINS_CERTIFICATE_CHAIN": (("verify-jetbrains-signer", "plugin-signer"),),
    "JETBRAINS_PRIVATE_KEY": (("sign-jetbrains-plugin", "plugin-signer"),),
    "JETBRAINS_PRIVATE_KEY_PASSWORD": (("unlock-jetbrains-key", "plugin-signer"),),
    "APPLE_DEVELOPER_ID_P12": (("sign-apple-binary", "developer-id-application"),),
    "APPLE_DEVELOPER_ID_P12_PASSWORD": (("import-apple-identity", "developer-id-application"),),
    "APPLE_TEAM_ID": (("match-apple-team", "developer-id-application"),),
    "APPLE_API_KEY_ID": (("read-notary-history", "apple-notary"),),
    "APPLE_API_ISSUER_ID": (("read-notary-history", "apple-notary"),),
    "APPLE_API_KEY_P8": (("read-notary-history", "apple-notary"),),
    "WINDOWS_SIGNING_PFX": (("sign-windows-binary", "windows-code-signing"),),
    "WINDOWS_SIGNING_PASSWORD": (("import-windows-certificate", "windows-code-signing"),),
}
NOTARIZE = re.compile(r"\bnotarize\.sh\b|\bnotarytool\s+submit\b|/forge/sign\.sh\b")
NOTARY_KEY = "APPLE_API_KEY_P8"
# The actions a release job may use. Each one gets the job's token unasked, so an action that is
# not named here is refused like an unknown command.
CHECKOUT = "actions/checkout"
DOWNLOAD = "actions/download-artifact"
CACHING = ("actions/setup-python", "actions/setup-node", "actions/setup-java")
ACTIONS = {
    CHECKOUT: (),
    DOWNLOAD: (("use-run-artifacts", "run-artifacts", RUNTIME),),
    "actions/upload-artifact": (("use-run-artifacts", "run-artifacts", RUNTIME),),
    "actions/upload-pages-artifact": (("use-run-artifacts", "run-artifacts", RUNTIME),),
    "actions/cache": (("use-build-cache", "build-cache", RUNTIME),),
    "actions/attest-build-provenance": (
        ("mint-provenance-identity", "sigstore", ID_TOKEN),
        ("store-provenance", REPOSITORY, TOKEN),
    ),
    "actions/configure-pages": (("read-pages", PAGES, TOKEN),),
    "actions/deploy-pages": (
        ("mint-pages-identity", PAGES, ID_TOKEN),
        ("deploy-pages", PAGES, TOKEN),
    ),
    "dtolnay/rust-toolchain": (),
    **dict.fromkeys(CACHING, ()),
}
READ_RELEASES = "read-releases"  # becomes a draft read where the job may see drafts
IMAGES = tuple(manifest.PACKAGES.values())
# Commands that use the job's token, each with what it does.
COMMANDS = (
    (r"\brelease_asset_plan\.py\b", ()),  # puts the token into a simulated expression, asks nothing
    (r"\brelease_on_green\.py\b", (("dispatch-workflow", "release.yml"), ("read-runs", "runs"))),
    (r"\brequired_ci_jobs\.py\b", (("read-runs", "runs"),)),
    (
        r"\bstage_candidate\.sh\b",
        (("create-draft", RELEASES), ("attach-draft-asset", RELEASES), (READ_RELEASES, RELEASES)),
    ),
    (
        r"\bpromote_engine_tags\.sh\s+verify\b",
        tuple(("put-existing-hash-tag", image) for image in IMAGES),
    ),
    (
        r"\bpromote_engine_tags\.sh\s+publish\b",
        tuple(("put-version-tag", image) for image in IMAGES),
    ),
    (r"\bverify_promotion\.sh\b|_stage\.py\b.*\bfetch\b", ((READ_RELEASES, RELEASES),)),
    (r"\bgh\s+release\s+(?:view|download|list)\b", ((READ_RELEASES, RELEASES),)),
    (
        r"(?:/repos|\brepos)/[^\s\"']+/releases\b|\bgh\s+api\s+\"\$endpoint\"",
        ((READ_RELEASES, RELEASES),),
    ),
    (r"\bpublish_homebrew\.sh\b", ((READ_RELEASES, RELEASES),)),
    (
        r"\bgh\s+release\s+create\b",
        (("create-version-tag", RELEASES), ("publish-release", RELEASES)),
    ),
    (
        r"\bgh\s+release\s+edit\b.*--draft=false",
        (("create-version-tag", RELEASES), ("publish-release", RELEASES)),
    ),
    (r"\bgh\s+release\s+edit\b.*--notes-file", (("edit-draft-notes", RELEASES),)),
    (r"\bgh\s+release\s+upload\b.*--clobber", (("replace-release-assets", RELEASES),)),
    (r"\bgh\s+release\s+upload\b(?!.*--clobber)", (("attach-draft-asset", RELEASES),)),
    (
        r"\bgh\s+run\s+(?:download|list|view)\b|/actions/(?:runs|artifacts)\b",
        (("read-runs", "runs"),),
    ),
    (r"\brepos/[^\s\"']+/pages\b", (("read-pages", PAGES),)),
    (
        r"\bgh\s+api\s+\"repos/\$\{?GITHUB_REPOSITORY\}?\"|\"gh\", \"api\", f?\"repos/[^\"]+/compare/",
        (("read-contents", REPOSITORY),),
    ),
)
DISPATCH = re.compile(r"\bgh\s+workflow\s+run\s+([\w.-]+\.ya?ml)\b")
# Calls of another service, counted in the workflows outside the list.
CALL = re.compile(r"\bgh\s+[a-z]+(?:\s+[a-z]+)?|\bgit\s+push\b|\bcurl\b")
# A command that changes something and is none of the above.
PUSH = re.compile(r"\bgit\b.*\spush\b")
UNPLACED = re.compile(
    r"\bgh\s+(?:issue|pr|secret|variable|repo|label|cache|ruleset)\b"
    r"|\bgh\s+release\s+delete|\bgh\s+workflow\s+(?!run\b)|\bgh\s+run\s+(?:cancel|delete|rerun)\b"
)
# ``gh api`` turns into a write with a field or a body unless it is told to read.
CHANGING_CALL = re.compile(
    r"\bgh\s+api\b.*(?:\s(?:--method|-X)[\s=]*(?!GET\b)\S|\s(?:-f|-F|--field|--raw-field|--input)\b)"
)
READING_CALL = re.compile(r"\s(?:--method|-X)[\s=]*GET\b")
# What each operation needs of the job's token. One that is not named here needs no permission: a
# public read, an entry, or another credential.
NEEDS = {
    "read-contents": ("contents", READ),
    "read-draft-release": ("contents", WRITE),
    "create-draft": ("contents", WRITE),
    "attach-draft-asset": ("contents", WRITE),
    "edit-draft-notes": ("contents", WRITE),
    "create-version-tag": ("contents", WRITE),
    "publish-release": ("contents", WRITE),
    "replace-release-assets": ("contents", WRITE),
    "put-existing-hash-tag": ("packages", WRITE),
    "put-version-tag": ("packages", WRITE),
    "read-runs": ("actions", READ),
    "dispatch-workflow": ("actions", WRITE),
    "mint-provenance-identity": ("id-token", WRITE),
    "mint-pages-identity": ("id-token", WRITE),
    "store-provenance": ("attestations", WRITE),
    "read-pages": ("pages", READ),
    "deploy-pages": ("pages", WRITE),
}
# A read permission that no step uses is a right all the same: every action of the job holds the
# token. It gets its row at the job. An unused write, or any other unused read, is refused.
HELD = {
    "contents": ("read-contents", REPOSITORY),
    "actions": ("read-runs", "runs"),
    "pages": ("read-pages", PAGES),
}
LEVELS = {"none": 0, READ: 1, WRITE: 2}
# A setting whose right value a file cannot name: its shape is judged here, and the job's own
# parser has to answer as well. Any other choice is compared with the effective value.
CHOICES = {
    "approved-candidate-sha": re.compile(r"[0-9a-f]{40}"),
    "approved-sums-digest": re.compile(r"[0-9a-f]{64}"),
    "valid-install-receipt": re.compile(r".+"),
    "valid-messenger-receipt": re.compile(r".+"),
    "eligible-runner": re.compile(r".+"),
    "intended-runner-or-fallback": re.compile(r".*"),
    "submission-fork": re.compile(r"(?!microsoft/)[A-Za-z0-9-]+/winget-pkgs", re.I),
    "intended-start-mode": re.compile(r"(?:true|false)?"),
    "intended-check-mode": re.compile(r"(?:true|false)?"),
    "intended-night-shift": re.compile(r"[01]?"),
}
CANDIDATE_SHA = "approved-candidate-sha"
ANSWERS = {
    "verified-signature": "signature_verified",
    "dispatchable-workflow": "dispatchable",
}

EXPRESSION = re.compile(r"\$\{\{(.*?)\}\}", re.S)
LITERAL = re.compile(r"'(?:[^']|'')*'")
SECRET = re.compile(r"\bsecrets\.([\w-]+)", re.I)
VARIABLE = re.compile(r"\bvars\.([\w-]+)(?:\s*\|\|\s*'([^']*)'\s*$)?", re.I)
WHOLE = re.compile(r"\b(?:secrets|vars|github)\b(?!\s*\.\s*[\w-])|\b(?:secrets|vars)\s+\.", re.I)
JOB_TOKEN = re.compile(r"\bgithub\.token\b|\bsecrets\.GITHUB_TOKEN\b", re.I)
MAPPED = re.compile(r"\$\{\{\s*secrets\.([\w-]+)\s*\}\}", re.I)
REFERENCE = re.compile(r"\$\{\{\s*(inputs|matrix)\.([\w.-]+)\s*\}\}")
CONDITIONAL = re.compile(
    r"\$\{\{\s*(inputs|matrix)\.([\w.-]+)\s*&&\s*'([\w-]+)'\s*\|\|\s*'([\w-]*)'\s*\}\}"
)
SWITCH = re.compile(r"(!?)inputs\.([\w-]+)")
LOCAL = re.compile(r"\./\.github/workflows/([\w.-]+\.ya?ml)")
# What an expression that makes a list of runs is made of, and the references that it may have.
PIECE = re.compile(r"\s*('(?:[^']|'')*'|&&|\|\||==|!=|[!(),]|[A-Za-z_][\w.-]*)")
GIVEN = re.compile(r"inputs\.([\w-]+)")
NAMED = re.compile(r"[a-z_][\w-]*(?:\.[a-z_][\w-]*)+")
HANDED_ON = re.compile(r"\$\{\{\s*inputs\.([\w-]+)\s*\}\}", re.I)
PLACEHOLDER = re.compile(r"\{\{|\}\}|\{(\d+)\}|[{}]")
BRACES = {"{{": "{", "}}": "}"}
UNSET = {"string": "", "boolean": False}
YES, NO = "true", "false"
EQUAL, UNEQUAL = "==", "!="
EVENT = "github.event_name"
INCLUDE, EXCLUDE = "include", "exclude"
LOCAL_ACTION = re.compile(r"\.(?:/(?!\.\.?(?:/|$))[\w.-]+)+")
# What may be left of an expression in a local action: the names that are read as such anyway.
READABLE = re.compile(r"github\.token|(?:secrets|vars)\.[\w-]+", re.I)
# The one action that lies in the codex submodule, which a release checkout leaves empty. This is
# its text at the commit below. It counts only while the repository pins that commit and the
# submodule is not there; where the file is there, the file is read.
CODEX = Path("codex/.github")
CODEX_PIN = Path("dreamference/runner/codex_branded_builder.py")
CODEX_READ_AT = b'CODEX_LOCKFILE_COMMIT: Final[str] = "064c6b8c737f5b41d171fdda80bd9ef10ad06eb3"'
RECORDED = {
    "./codex/.github/actions/setup-msvc-env": b"""
name: setup-msvc-env
inputs:
  target:
    required: true
  host-arch:
    required: false
    default: ""
runs:
  using: composite
  steps:
    - name: Expose MSVC SDK environment
      shell: pwsh
      env:
        HOST_ARCH: ${{ inputs.host-arch }}
        TARGET: ${{ inputs.target }}
      run: '& "$env:GITHUB_ACTION_PATH/setup-msvc-env.ps1" -Target "$env:TARGET" -HostArch "$env:HOST_ARCH"'
"""
}


class Open(NamedTuple):
    """An input that only the run knows, as the expression that hands it in."""

    text: str


class Chosen(NamedTuple):
    """What a list hangs on that no input settles, and what it reads as there."""

    call: dict  # the inputs as the call writes them
    inputs: dict  # the same inputs, and the defaults, as they arrive through all the callers
    job: str  # the job of the entry that makes the value
    made_by: str  # the SHA-256 of that job's outputs and of its steps with an id
    reads: dict  # a value of the kind that job makes


# The one list of runs that hangs on what an earlier job says: the Windows desktop app is built for
# Arm except in the version 0.9.12, and the dry run's job ``gate`` makes the version, always with a
# development suffix. It counts only with this matrix, this call and this ``gate``; a change of any
# of them is refused. The number of runs is not written here: it follows from the matrix.
CHOSEN = {
    (
        "windows.yml",
        "${{ fromJSON(inputs.version == '0.9.12' && "
        """'[{"runner":"windows-latest","target":"x86_64-pc-windows-msvc","arch":"x64"}]' || """
        """'[{"runner":"windows-11-arm","target":"aarch64-pc-windows-msvc","arch":"arm64"}, """
        """{"runner":"windows-latest","target":"x86_64-pc-windows-msvc","arch":"x64"}]') }}""",
    ): Chosen(
        call={
            "display_version": "${{ inputs.display_version }}",
            "sign": "${{ inputs.sign }}",
            "version": "${{ inputs.version }}",
            "windows_x64_runner": "${{ inputs.windows_x64_runner }}",
            "windows_engine_runner": "${{ inputs.windows_engine_runner }}",
        },
        inputs={
            "display_version": "",
            "sign": False,
            "version": Open("${{ needs.gate.outputs.version }}"),
            "windows_x64_runner": Open("${{ inputs.windows_x64_runner || 'box' }}"),
            "windows_engine_runner": "",
        },
        job="gate",
        made_by="881c141d272eee9ea999738e06d80c0ee0284a64cd627cb4fd07e30b315640f2",
        reads={"version": "0.9.12-dev.1"},
    ),
}
# The names that two jobs of one release workflow share today, with the files they stand in. The
# run time refuses them all; one more is an issue of the list, so that it is seen before a release.
SHARED = {
    "release.yml": {
        "select": "amd-linux-platform.yml search-service-conformance.yml",
        "build": "build-clients.yml jetbrains-plugin.yml mac-engine.yml mac-preview.yml release.yml",
        "homebrew": "build-clients.yml package-channels.yml",
        "open-vsx": "ide-extension.yml release.yml",
        "publish": "jetbrains-plugin.yml release-promote.yml",
        "messengers-e2e": "messengers-e2e.yml release-build.yml",
        "winget": "package-channels.yml release.yml",
        "desktop": "release-build.yml windows.yml",
        "ragon": "release-build.yml windows.yml",
        "suites": "release-check-suites.yml release.yml",
    },
    "release-candidate.yml": {
        "select": "amd-linux-platform.yml search-service-conformance.yml",
        "build": "build-clients.yml mac-engine.yml mac-preview.yml release-candidate.yml",
        "messengers-e2e": "messengers-e2e.yml release-build.yml",
        "desktop": "release-build.yml windows.yml",
        "ragon": "release-build.yml windows.yml",
        "suites": "release-candidate.yml release-check-suites.yml",
    },
    "release-check-suites.yml": {
        "select": "amd-linux-platform.yml search-service-conformance.yml",
    },
    "launcher-macos.yml": {
        "select": "amd-linux-platform.yml launcher-macos.yml",
    },
}
RENAME = "rename one of the jobs of this name: a run tells only the name, not which of them it is"


class RefusalError(Exception):
    """One fixed word for the output, and the place in the workflow files where that is known."""

    def __init__(self, issue, **where):
        """Keep the place apart from the word."""
        super().__init__(issue)
        self.where = where


@contextmanager
def _at(**where):
    """Name the place of a refusal; the innermost place wins."""
    try:
        yield
    except RefusalError as refusal:
        refusal.where = {**where, **refusal.where}
        raise


class Use(NamedTuple):
    """One right as the workflow files use it."""

    workflow: str
    job: str
    step: str
    operation: str
    target: str
    credential: str
    environment: str


class Job(NamedTuple):
    """One variant of a job as it runs for its caller."""

    workflow: str
    path: str
    file: str
    key: str
    body: dict
    shared: dict
    secrets: dict | None
    environment: str
    grants: dict | None
    bare: bool  # outside an environment that another variant of the same job is in
    run: int  # the same for the two sides of one run whose environment only the run knows


def _loader(yaml):
    class Loader(getattr(yaml, "CSafeLoader", yaml.SafeLoader)):
        """The safe loader, which also refuses a repeated key."""

    def mapping(loader, node):
        keys = [loader.construct_object(key, deep=True) for key, _ in node.value]
        if len({str(key) for key in keys}) != len(keys) or MERGE in keys:
            raise RefusalError("unreadable-workflow")
        return loader.construct_mapping(node, deep=True)

    Loader.add_constructor("tag:yaml.org,2002:map", mapping)
    return Loader


def read_workflows(root):
    """Parse every workflow file; one that cannot be read refuses the whole question."""
    try:
        import yaml
    except ImportError:
        raise RefusalError("no-workflow-parser") from None
    loader = _loader(yaml)
    found = {}
    path = None
    try:
        for path in sorted((root / WORKFLOWS).iterdir()):
            if path.suffix not in {".yml", ".yaml"}:
                continue
            document = yaml.load(manifest.read_bytes(path), loader)
            # YAML 1.1 reads the key ``on`` as true.
            triggers = document[ON] if ON in document else document[True]
            names = {triggers} if isinstance(triggers, str) else set(triggers)
            if not document["jobs"] or not names:
                raise RefusalError("unreadable-workflow")
            found[path.name] = (document, names, triggers)
    except (
        OSError,
        ValueError,
        TypeError,
        KeyError,
        AttributeError,
        RecursionError,
        yaml.YAMLError,
    ):
        where = {"workflow": path.name} if path else {}
        raise RefusalError("unreadable-workflow", **where) from None
    return found, Actions(root, loader)


OUTER = {"environment": NONE, "grants": {}, "bare": False}


def _strings(value):
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for item in value.values():
            yield from _strings(item)
    elif isinstance(value, list):
        for item in value:
            yield from _strings(item)


def _expressions(body):
    """Yield the expressions of a part of a job; ``if`` is one without its braces."""
    texts = [match for text in _strings(body) for match in EXPRESSION.findall(text)]
    if isinstance(body, dict) and isinstance(body.get("if"), str):
        texts.append(body["if"])
    for text in texts:
        if WHOLE.search(LITERAL.sub("''", text)):
            raise RefusalError("unresolved-workflow")
        yield text.strip()


def _fill(value, kind, lookup):
    """Put in what is known of ``matrix.X`` or ``inputs.X``; the rest stays an expression."""
    if isinstance(value, dict):
        return {key: _fill(item, kind, lookup) for key, item in value.items()}
    if isinstance(value, list):
        return [_fill(item, kind, lookup) for item in value]
    if not isinstance(value, str):
        return value

    def known(match):
        found = lookup(match[2]) if match[1] == kind else None
        if isinstance(found, bool):
            return str(found).lower()
        return match[0] if found is None else str(found)

    whole = REFERENCE.fullmatch(value)
    if whole and whole[1] == kind and isinstance(lookup(whole[2]), bool):
        return lookup(whole[2])
    return REFERENCE.sub(known, value)


def _fixed(value):
    """Return a value of a matrix, or None where only the run knows it."""
    if value is None:
        return ""
    plain = isinstance(value, (bool, int, float, str))
    return value if plain and not EXPRESSION.search(str(value)) else None


def _truth(value):
    return value is not None and value is not False and value != "" and value != 0


def _same(left, right):
    """Compare as the run does, which ignores case; two kinds are not compared."""
    if type(left) is not type(right) or not isinstance(left, (str, bool)):
        raise RefusalError("unresolved-workflow")
    return left.lower() == right.lower() if isinstance(left, str) else left is right


def _format(pattern, *values):
    def put(match):
        if match[0] in BRACES:
            return BRACES[match[0]]
        if match[1] is None or int(match[1]) >= len(values):
            raise RefusalError("unresolved-workflow")
        return values[int(match[1])]

    return PLACEHOLDER.sub(put, pattern)


def _from_json(text):
    try:
        return json.loads(text)
    except (ValueError, RecursionError):
        raise RefusalError("unresolved-workflow") from None


# Each function with the numbers of arguments it takes; an argument is a text.
FUNCTIONS = {
    "fromjson": (_from_json, range(1, 2)),
    "format": (_format, range(1, 100)),
    "startswith": (lambda text, part: text.lower().startswith(part.lower()), range(2, 3)),
    "endswith": (lambda text, part: text.lower().endswith(part.lower()), range(2, 3)),
}


class Expression:
    """Work out an expression from the inputs and the event; what they do not settle is refused.

    Each rule returns a function, so the side of ``&&`` or ``||`` that the run does not look at is
    read but not asked for: a part that is missing there is refused, a name without a value is not.
    """

    def __init__(self, text, inputs, event):
        """Take the text between the braces, the inputs by name, and the event or None."""
        self.tokens = []
        self.inputs = inputs
        self.event = event
        at, text = 0, text.rstrip()
        while at < len(text):
            if not (match := PIECE.match(text, at)):
                raise RefusalError("unresolved-workflow")
            self.tokens.append(match[1])
            at = match.end()
        self.tokens.reverse()

    def value(self):
        """Return the value of the whole text."""
        try:
            found = self._either()
            if self.tokens:
                raise RefusalError("unresolved-workflow")
            return found()
        except RecursionError:
            raise RefusalError("unresolved-workflow") from None

    def _takes(self, *wanted):
        return self.tokens.pop() if self.tokens and self.tokens[-1] in wanted else None

    def _needs(self, wanted):
        if not self._takes(wanted):
            raise RefusalError("unresolved-workflow")

    def _either(self):
        left = self._both()
        while self._takes("||"):
            left = self._choice(left, self._both(), ends=True)
        return left

    def _both(self):
        left = self._equal()
        while self._takes("&&"):
            left = self._choice(left, self._equal(), ends=False)
        return left

    @staticmethod
    def _choice(left, right, *, ends):
        def choose():
            value = left()
            return value if _truth(value) is ends else right()

        return choose

    def _equal(self):
        left = self._one()
        while sign := self._takes(EQUAL, UNEQUAL):
            left = self._compared(left, self._one(), equal=sign == EQUAL)
        return left

    @staticmethod
    def _compared(left, right, *, equal):
        return lambda: _same(left(), right()) is equal

    def _one(self):
        if self._takes("!"):
            inner = self._one()
            return lambda: not _truth(inner())
        if self._takes("("):
            inner = self._either()
            self._needs(")")
            return inner
        token = self.tokens.pop() if self.tokens else ""
        if token.startswith("'"):
            return lambda: token[1:-1].replace("''", "'")
        name = token.lower()
        if self._takes("("):
            return self._call(name)
        if name in {YES, NO}:
            return lambda: name == YES
        # The end, a sign or a bare word stands where a value has to be.
        if not NAMED.fullmatch(name):
            raise RefusalError("unresolved-workflow")
        return lambda: self._read(name)

    def _call(self, name):
        arguments = [self._either()]
        while self._takes(","):
            arguments.append(self._either())
        self._needs(")")
        function, numbers = FUNCTIONS.get(name, (None, ()))
        if len(arguments) not in numbers:
            raise RefusalError("unresolved-workflow")

        def run():
            values = [argument() for argument in arguments]
            if not all(isinstance(value, str) for value in values):
                raise RefusalError("unresolved-workflow")
            return function(*values)

        return run

    def _read(self, name):
        match = GIVEN.fullmatch(name)
        value = self.inputs.get(match[1]) if match else None
        if name == EVENT:
            value = self.event
        if value is None or isinstance(value, Open):
            raise RefusalError("unresolved-workflow")
        return value


class Handed(NamedTuple):
    """What the calls down to a workflow hand in, for the lists of runs."""

    file: str
    entry: dict  # the workflow that starts it all
    event: str | None  # the event, where the entry has only one
    call: dict  # the inputs as the last call writes them
    inputs: dict  # each input by its name in small letters: its value, or ``Open``

    def value(self, text, **instead):
        """Work out a text that is one whole expression, or has none."""
        if not EXPRESSION.search(text):
            return text
        match = EXPRESSION.fullmatch(text)
        if not match:
            raise RefusalError("unresolved-workflow")
        return Expression(match[1], {**self.inputs, **instead}, self.event).value()

    def into(self, file, call, declared):
        """Return what a call of this workflow hands on, with the declared defaults."""
        given = {name.lower(): value for name, value in call.items()}
        known = {name.lower(): form or {} for name, form in declared.items()}
        # Two spellings of one name, or a name that is not declared, have no one meaning.
        if len(given) < len(call) or len(known) < len(declared) or not given.keys() <= known.keys():
            raise RefusalError("unresolved-workflow")
        inputs = {}
        for name, form in known.items():
            kind = form.get("type")
            value = given[name] if name in given else form.get("default", UNSET.get(kind))
            # Without an input that it demands, the call fails; the default is not its value.
            missing = name not in given and form.get("required", False) is not False
            inputs[name] = Open(name) if missing else self._arrives(value, kind)
        return Handed(file, self.entry, self.event, call, inputs)

    def _arrives(self, value, kind):
        text = str(value)
        if isinstance(value, str):
            # An input that is only handed on stays open as what it was at its source.
            whole = HANDED_ON.fullmatch(value)
            passed = self.inputs.get(whole[1].lower()) if whole else None
            if isinstance(passed, Open):
                return passed
            try:
                value = self.value(value)
            except RefusalError:
                return Open(text)
        # A value of another type is turned into the declared one by rules that are not read here.
        return value if type(value) is {"string": str, "boolean": bool}.get(kind) else Open(text)

    def runs(self, text):
        """Return the list that an expression in a matrix makes."""
        try:
            return self.value(text)
        except RefusalError:
            chosen = CHOSEN.get((self.file, text))
            if not chosen or (chosen.call, chosen.inputs) != (self.call, self.inputs):
                raise
            maker = self.entry["jobs"].get(chosen.job) or {}
            # Only a step with an id can say something that the outputs of its job take up.
            speaking = [step for step in maker.get(STEPS) or [] if step.get("id")]
            made_by = json.dumps([maker.get("outputs"), speaking], sort_keys=True, default=str)
            if hashlib.sha256(made_by.encode()).hexdigest() != chosen.made_by:
                raise
            return self.value(text, **chosen.reads)


def _written_out(matrix, handed):
    """Return a matrix whose runs can be counted; one that cannot be worked out is refused."""
    if isinstance(matrix, str):
        raise RefusalError("unresolved-workflow")
    lists = {}
    for key, value in matrix.items():
        if isinstance(value, str):
            value = handed.runs(value)
        # An empty list starts nothing or fails the run, so it is no number of runs.
        if not isinstance(value, list) or not (value or key == EXCLUDE):
            raise RefusalError("unresolved-workflow")
        if key in {INCLUDE, EXCLUDE} and not all(isinstance(entry, dict) for entry in value):
            raise RefusalError("unresolved-workflow")
        lists[key] = value
    axes = {key: value for key, value in lists.items() if key not in {"include", "exclude"}}
    left_out = lists.get("exclude", [])
    entries = [*left_out, *lists.get("include", [])]
    values = [*itertools.chain(*axes.values()), *(v for entry in entries for v in entry.values())]
    # Without an axis each included entry is one run, whatever its values are.
    if (axes and None in map(_fixed, values)) or not all(
        entry and entry.keys() <= axes.keys() for entry in left_out
    ):
        raise RefusalError("unresolved-workflow")
    return lists


def _variants(strategy, handed=None):
    """Yield a lookup of ``matrix.X`` for each variant; with ``handed`` every run must be known."""
    matrix = (strategy or {}).get("matrix") or {}
    if isinstance(matrix, str):
        matrix = {"include": matrix}
    open_ended = any(isinstance(value, str) for value in matrix.values())
    if handed:
        matrix = _written_out(matrix, handed)
    axes = {key: value for key, value in matrix.items() if key not in {"include", "exclude"}}
    lists = [[None] if isinstance(v, str) else [_fixed(item) for item in v] for v in axes.values()]
    found = [dict(zip(axes, values, strict=True)) for values in itertools.product(*lists)]
    left_out, added = (
        [] if isinstance(part := matrix.get(name) or [], str) else part
        for name in ("exclude", "include")
    )
    # A value that only the run knows leaves nothing out.
    found = [
        variant
        for variant in found
        if not any(all(variant.get(k) == v for k, v in entry.items()) for entry in left_out)
    ]
    originals = [dict(variant) for variant in found] if axes else []
    found = found if axes else []
    for entry in added:
        values = {key: _fixed(value) for key, value in entry.items()}
        hits = [
            variant
            for variant, own in zip(found, originals, strict=False)
            if all(own[key] in (None, value) for key, value in values.items() if key in own)
        ]
        for variant in hits:
            variant.update({key: value for key, value in values.items() if key not in axes})
        if not hits or any(None in own.values() for own in originals):
            found.append(values)
    # A job without a matrix runs once; a matrix that leaves no run has no number.
    if handed and not found and MATRIX in (strategy or {}):
        raise RefusalError("unresolved-workflow")
    for variant in found or [{}]:
        # A part of a value (``matrix.X.Y``) is not followed, so it stays unknown.
        yield lambda name, known=variant: known.get(
            name, None if open_ended or PART in name else ""
        )


def _input(name, call, parent):
    """Return what an input can be: a literal, or None where only the run knows it."""
    if call is None:
        return None
    given, declared = call
    value = given[name] if name in given else (declared.get(name) or {}).get("default", False)
    value = _fill(value, "inputs", parent)
    if isinstance(value, bool):
        return value
    # ``'false'`` is a word or a switch, by the input's type: both stay possible.
    if isinstance(value, str) and not EXPRESSION.search(value):
        return None if value.lower() in {"true", "false"} else value
    return None


def _never_runs(condition, lookup):
    """Say whether the caller's own fixed inputs rule a job out; any doubt means it runs."""
    text = str(condition or "")
    text = match[1] if (match := EXPRESSION.fullmatch(text)) else text
    if EITHER in text:
        return False
    for part in text.split("&&"):
        if match := SWITCH.fullmatch(part.strip()):
            value = lookup(match[2])
            if value in EMPTY if not match[1] else value is True:
                return True
    return False


def _environments(value, lookup, variant):
    """Return the environments a variant can be in: both, where only the run knows which."""
    name = value.get("name") if isinstance(value, dict) else value
    if name is None or name == "":
        return (NONE,)
    if not isinstance(name, str):
        raise RefusalError("unresolved-workflow")
    name = _fill(_fill(name, "matrix", variant), "inputs", lookup)
    if match := CONDITIONAL.fullmatch(name):
        met = (variant if match[1] == MATRIX else lookup)(match[2])
        sides = match[3], match[4] or NONE
        return sides if met is None else (sides[met in EMPTY],)
    if not isinstance(name, str) or EXPRESSION.search(name):
        raise RefusalError("unresolved-workflow")
    return (name or NONE,)


def _permissions(job, document, ceiling):
    """Return what the whole chain of callers leaves to a job; None where nobody declares it.

    An entry has no ceiling (``ANY``). A default that is not written down can be anything, so it
    supports nothing, also as the ceiling of a called job.
    """
    own = job.get(PERMISSIONS, document.get(PERMISSIONS))
    if own is None:
        return None if ceiling is ANY else ceiling
    if not isinstance(own, dict) or not set(own.values()) <= LEVELS.keys():
        raise RefusalError("unresolved-workflow")
    if ceiling is None:
        return None
    if ceiling is not ANY:
        own = {
            scope: min(level, ceiling.get(scope, "none"), key=LEVELS.get)
            for scope, level in own.items()
        }
    return {scope: level for scope, level in own.items() if LEVELS[level]}


def _passed_secrets(call, secrets):
    """Resolve the secrets a caller hands on to the names they have at their source."""
    given = call.get("secrets") or {}
    if not isinstance(given, dict):
        raise RefusalError("inherited-secrets")
    passed = {}
    for name, value in given.items():
        match = MAPPED.fullmatch(value) if isinstance(value, str) else None
        if not match:
            raise RefusalError("unresolved-workflow")
        source = match[1].upper()
        if secrets is not None:
            source = secrets.get(source)
        if source:
            passed[name.upper()] = source
    return passed


class Walk:
    """Expand one workflow into the jobs that run, through every workflow it calls."""

    def __init__(self, workflows, entry, *, counted=False):
        """Start at ``entry`` with nothing handed in; ``counted`` refuses unknown matrices."""
        self.workflows = workflows
        self.entry = entry
        self.counted = counted
        self.runs = itertools.count()

    def jobs(self):
        """Yield each variant of each effective job of the entry."""
        document, events, _ = self.workflows[self.entry]
        events = events - {RUNNABLE}
        event = next(iter(events)) if len(events) == 1 else None
        handed = Handed(self.entry, document, event, {}, {}) if self.counted else None
        yield from self._expand(self.entry, (), (self.entry,), None, ANY, lambda _: None, handed)

    def _expand(self, name, prefix, chain, secrets, ceiling, lookup, handed):  # noqa: PLR0913
        document = self.workflows[name][0]
        for key, body in document["jobs"].items():
            if _never_runs(body.get("if"), lookup):
                continue
            # A called workflow's only job is its caller; of several, each keeps its own name.
            path = (*prefix, key) if not prefix or len(document["jobs"]) > 1 else prefix
            place = {"workflow": self.entry, "path": "/".join(path), "file": name, "key": key}
            with _at(workflow=name, job=key):
                grants = _permissions(body, document, ceiling)
                variants = list(_variants(body.get("strategy"), handed))
                if USES not in body:
                    inherited = document, secrets, grants, lookup
                    yield from self._alternatives(place, body, variants, *inherited)
                    continue
                called, declared = self._called(body, chain)
                passed = _passed_secrets(body, secrets)
            for variant in variants:
                # What the call itself reads belongs to the calling job.
                own = {k: v for k, v in body.items() if k not in {"secrets", USES, PERMISSIONS}}
                own = {"with": _fill(own, "matrix", variant), STEPS: []}
                run = next(self.runs)
                yield Job(**place, body=own, shared={}, secrets=secrets, run=run, **OUTER)
                call = (own["with"].get("with") or {}, declared)
                with _at(workflow=name, job=key):
                    below = handed and handed.into(called, *call)
                yield from self._expand(
                    called,
                    path,
                    (*chain, called),
                    passed,
                    grants,
                    lambda item, call=call, up=lookup: _input(item, call, up),
                    below,
                )

    def _alternatives(self, place, body, variants, document, secrets, grants, lookup):  # noqa: PLR0913
        shared = {"env": document.get("env") or {}, "defaults": document.get("defaults")}
        sides = [
            (variant, environment, run)
            for variant, run in zip(variants, self.runs, strict=False)
            for environment in _environments(body.get("environment"), lookup, variant)
        ]
        entered = any(environment != NONE for _, environment, _ in sides)
        for variant, environment, run in sides:
            yield Job(
                **place,
                body=_fill(body, "matrix", variant),
                shared=shared,
                secrets=secrets,
                environment=environment,
                grants=grants,
                bare=entered and environment == NONE,
                run=run,
            )

    def _called(self, body, chain):
        match = LOCAL.fullmatch(body[USES])
        if not match or match[1] in chain or match[1] not in self.workflows:
            raise RefusalError("unresolved-workflow")
        triggers = self.workflows[match[1]][2]
        declared = (triggers.get(RUNNABLE) or {}) if isinstance(triggers, dict) else {}
        return match[1], declared.get("inputs") or {}


class Actions:
    """Read the steps of the repository's own actions."""

    def __init__(self, root, loader):
        """Read below ``root`` only."""
        self.root = root
        self.loader = loader

    def _raw(self, name):
        folder = self.root / name
        for file in ("action.yml", "action.yaml"):
            if os.path.lexists(folder / file):
                return manifest.read_bytes(folder / file)
        pinned = not (self.root / CODEX).exists() and name in RECORDED
        if pinned and CODEX_READ_AT in manifest.read_bytes(self.root / CODEX_PIN).splitlines():
            return RECORDED[name]
        raise ValueError

    def steps(self, name, given):
        """Return an action's steps with its inputs put in; any doubt refuses."""
        import yaml

        try:
            if not LOCAL_ACTION.fullmatch(name):
                raise ValueError
            document = yaml.load(self._raw(name), self.loader)
            declared = document.get("inputs") or {}
            steps = document["runs"][STEPS]
            if document["runs"]["using"] != COMPOSITE or not isinstance(steps, list):
                raise ValueError
            values = {key: (item or {}).get("default", "") for key, item in declared.items()}
            values.update({key: "" if value is None else value for key, value in given.items()})
            steps = [_fill(step, "inputs", lambda key: values.get(key, "")) for step in steps]
            for step in steps:
                # A condition counts as met, so it may stay open. Nothing else may.
                rest = {key: value for key, value in step.items() if key != IF}
                if not all(READABLE.fullmatch(text) for text in _expressions(rest)):
                    raise ValueError
                if not {USES, RUN} & step.keys():
                    raise ValueError
        except (ValueError, TypeError, KeyError, AttributeError, RecursionError, yaml.YAMLError):
            raise RefusalError("unread-action") from None
        return steps


def _step_name(step):
    if step.get("name"):
        return step["name"]
    if step.get("uses"):
        return step["uses"].partition("@")[0]
    return step.get("id") or "(unnamed)"


def _commands(step):
    """Join continued lines and drop comments."""
    text = re.sub(r"[\\`]\n\s*", " ", step.get(RUN) or "")
    return [line for line in text.splitlines() if not line.lstrip().startswith("#")]


class Rights:
    """Collect the rights of one effective job."""

    def __init__(self, job, actions):
        """Read the job's own level first, then its steps in order."""
        self.job = job
        self.actions = actions
        self.uses = {}
        self.defaults = {}
        self.secret_names = set()
        own = {key: value for key, value in job.body.items() if key != STEPS}
        level = [{"if": own.pop("if", None), **own}, job.shared]
        self.token_everywhere = False
        with _at(step=JOB_LEVEL):
            for part in level:
                self.token_everywhere |= self._context(part, JOB_LEVEL)
        placed = [self._step(step) for step in job.body.get("steps") or []]
        if self.token_everywhere and not any(placed):
            raise RefusalError("unclassified-use")
        self._level()

    def add(self, step, operation, target, credential):
        """Keep the first step that uses a right."""
        job = self.job
        use = Use(job.workflow, job.path, step, operation, target, credential, job.environment)
        self.uses.setdefault(_right(use), use)

    def _secret(self, name, step):
        """Resolve a name; a called job without an environment gets only what it was handed."""
        secrets = self.job.secrets
        if secrets is None and self.job.bare:
            return  # the environment's own secrets are empty outside it
        source = name if secrets is None else secrets.get(name)
        if source is None:
            if self.job.environment == NONE:
                return
            source = name
        self.secret_names.add(source)
        for operation, target in SECRETS.get(source, ()):
            self.add(step, operation, target, source)
        if source not in SECRETS:
            raise RefusalError("unclassified-use")

    def _context(self, part, step):
        """Place the secrets and settings of one part, and say whether it hands on the token."""
        token = False
        for text in _expressions(part):
            token |= bool(JOB_TOKEN.search(text))
            for name in SECRET.findall(text):
                if name.upper() != TOKEN:
                    self._secret(name.upper(), step)
            for name, default in VARIABLE.findall(text):
                # Two defaults for one setting are none: an unset value then matches no choice.
                if self.defaults.setdefault(name.upper(), default) != default:
                    self.defaults[name.upper()] = ""
                self.add(step, SETTING, name.upper(), name.upper())
        return token

    def _step(self, step, name=None, chain=()):
        """Place one step; the steps of a local action go by the name of the step that uses it."""
        name = name or _step_name(step)
        with _at(step=name):
            return self._place(step, name, chain)

    def _place(self, step, name, chain):
        token = self._context(step, name)
        lines = _commands(step)
        before = self.secret_names and NOTARY_KEY in self.secret_names
        if before and any(NOTARIZE.search(line) for line in lines):
            self.add(name, "submit-notarization", "apple-notary", NOTARY_KEY)
        if step.get("uses"):
            return self._action(step, name, token, chain)
        # A checkout can leave the job's token behind for git, so a push needs no token of its own.
        if any(PUSH.search(line) for line in lines):
            raise RefusalError("unclassified-use")
        if not (token or self.token_everywhere):
            return False
        # With a secret as its token, the command acts for that secret, which has its own rows.
        own = str((step.get("env") or {}).get("GH_TOKEN", ""))
        foreign = bool(SECRET.search(own)) and not JOB_TOKEN.search(own)
        placed = self._token(name, lines, foreign)
        if token and not placed:
            raise RefusalError("unclassified-use")
        return placed

    def _action(self, step, name, token, chain):
        action = step["uses"].partition("@")[0]
        given = step.get("with") or {}
        if action.startswith("."):
            if action in chain:
                raise RefusalError("unread-action")
            steps = self.actions.steps(step["uses"], given)
            placed = [self._step(inner, name, (*chain, action)) for inner in steps]
            if token and not any(placed):
                raise RefusalError("unclassified-use")
            return any(placed)
        if action not in ACTIONS:
            raise RefusalError("unread-action" if chain else "unclassified-use")
        for operation, target, credential in ACTIONS[action]:
            self.add(name, operation, target, credential)
        if action == CHECKOUT:
            self.add(name, "read-contents", given.get("repository", REPOSITORY), TOKEN)
        elif action == DOWNLOAD and token:
            self.add(name, "read-runs", "runs", TOKEN)
        elif action in CACHING and given.get("cache"):
            self.add(name, "use-build-cache", "build-cache", RUNTIME)
        elif token:
            raise RefusalError("unclassified-use")
        return True

    def _token(self, name, lines, foreign):
        """Place every command that uses the job's token; an unknown change is refused."""
        found = []
        for line in lines:
            changes = CHANGING_CALL.search(line) and not READING_CALL.search(line)
            if not foreign and (changes or UNPLACED.search(line)):
                raise RefusalError("unclassified-use")
            found += [(("dispatch-workflow", target),) for target in DISPATCH.findall(line)]
            found += [rights for pattern, rights in COMMANDS if re.search(pattern, line)]
        drafts = (self.job.grants or {}).get(CONTENTS) == WRITE
        releases = "read-draft-release" if drafts else "read-published-releases"
        for operation, target in (right for rights in found for right in rights):
            known = releases if operation == READ_RELEASES else operation
            self.add(name, known, target, TOKEN)
        return bool(found)

    def _level(self):
        """Judge what belongs to the job as a whole: its environment and its permissions."""
        if self.job.environment != NONE:
            # A secret of the environment is another right than getting in, with another grant.
            operation = ENTER_PAGES if self.job.environment == PAGES else ENTER
            self.add(JOB_LEVEL, operation, self.job.environment, TOKEN)
        explained = self._needed()
        for scope, level in (self.job.grants or {}).items():
            unused = scope not in explained
            if (level == WRITE and explained.get(scope, 0) < LEVELS[WRITE]) or (
                unused and scope not in HELD
            ):
                raise RefusalError("unclassified-use", step=JOB_LEVEL)
            if unused:
                self.add(JOB_LEVEL, *HELD[scope], TOKEN)

    def _needed(self):
        """Return the level that the rights need of each scope, once the job has it."""
        grants = self.job.grants
        needed = {}
        for use in self.uses.values():
            if use.credential not in {TOKEN, ID_TOKEN} or use.operation in {ENTER, ENTER_PAGES}:
                continue
            if grants is None:
                raise RefusalError("undeclared-permission", step=use.step)
            if use.operation == READ_CONTENTS and use.target != REPOSITORY:
                continue  # another repository: only a public one, which needs no permission
            scope, level = NEEDS.get(use.operation, (None, "none"))
            if LEVELS[grants.get(scope, "none")] < LEVELS[level]:
                raise RefusalError("permission-not-granted", step=use.step)
            needed[scope] = max(needed.get(scope, 0), LEVELS[level])
        return needed


def _right(use):
    """Return what makes a right: the same one at a later step is not another."""
    return use[:2] + use[3:]


def _steps(steps, actions, chain=()):
    """Yield the steps of a job, and those of its local actions in their place."""
    for step in steps or []:
        yield step
        name = step.get(USES) or ""
        if not name.startswith("."):
            continue
        with _at(step=_step_name(step)):
            if name in chain:
                raise RefusalError("unread-action")
            yield from _steps(actions.steps(name, step.get("with") or {}), actions, (*chain, name))


def _credentials(job, part):
    """Yield each naming of the job's token or a secret in one part of a job."""
    handed = job.secrets is not None and job.environment == NONE
    for text in _expressions(part):
        yield from ("token" for _ in JOB_TOKEN.findall(text))
        for name in map(str.upper, SECRET.findall(text)):
            source = job.secrets.get(name) if handed else name
            if source and name != TOKEN:
                yield "secret " + source


def _spent(job, actions):
    """Count everything that one variant of a job outside the list uses, in fixed words."""
    own = {key: value for key, value in job.body.items() if key != STEPS}
    steps = list(_steps(job.body.get(STEPS), actions))
    grants = {"undeclared": WRITE} if job.grants is None else job.grants
    named = [use for part in (own, job.shared, *steps) for use in _credentials(job, part)]
    spent = Counter([*(f"{level} {scope}" for scope, level in grants.items()), *named])
    if job.environment != NONE:
        spent["env " + job.environment] += 1
    spent.update("use " + step[USES].partition("@")[0] for step in steps if step.get(USES))
    if named or WRITE in grants.values():
        # A program that runs beside a credential can use it without saying so.
        spent["run"] = sum(RUN in step for step in steps)
    calls = [call for step in steps for line in _commands(step) for call in CALL.findall(line)]
    spent.update("call " + " ".join(call.split()) for call in calls)
    return +spent


def _counted(text):
    """Read one line of ``COUNTED``."""
    parts = (part.partition(" x") for part in text.split(", "))
    return Counter({use: int(number or 1) for use, _, number in parts})


def _outside(workflows, name, actions):
    """Hold a workflow outside the list to what all its runs together use today."""
    runs, jobs, files = {}, {}, {}
    for job in Walk(workflows, name, counted=True).jobs():
        with _at(workflow=job.file, job=job.key):
            # The two sides of one run are alternatives; the runs are not.
            one = job.path, job.run
            runs[one] = runs.get(one, Counter()) | _spent(job, actions)
            files[job.path] = job.file
    for (path, _), spent in runs.items():
        jobs[path] = jobs.get(path, Counter()) + spent
    allowed = {path: _counted(uses) for path, uses in COUNTED.get(name, {}).items()}
    for path in sorted(jobs.keys() | allowed.keys()):
        now, before = jobs.get(path, Counter()), allowed.get(path, Counter())
        changed = (now - before) or (before - now)
        if name not in COUNTED:
            changed = [use for use in now if use.partition(" ")[0] in {"env", "secret", WRITE}]
        if changed:
            use = min(changed)
            numbers = {"listed": str(before[use]), "found": str(now[use])}
            where = {"workflow": name, "job": path, "file": files.get(path, name), "use": use}
            raise RefusalError("unlisted-workflow", **where, **numbers)


def _shared_names(workflows, entry):
    """Return each name that two jobs of the entry and all it calls have, with their files."""
    files, names = [entry], {}
    for name in files:
        for body in workflows[name][0]["jobs"].values():
            match = LOCAL.fullmatch(body.get(USES) or "")
            if match and match[1] in workflows and match[1] not in files:
                files.append(match[1])
    for name in sorted(files):
        for key in workflows[name][0]["jobs"]:
            names.setdefault(key, []).append(name)
    return {(entry, key): places for key, places in names.items() if len(places) > 1}


def _places(shared):
    """Say where the jobs of each shared name are, and what to do."""
    return [
        {"entry": entry, "workflow": name, "job": key, "do": RENAME}
        for (entry, key), names in shared.items()
        for name in names
    ]


class Found(NamedTuple):
    """What the workflow files use."""

    uses: list
    defaults: dict
    shared: dict  # the names of an entry that more than one job has
    files: set


def effective_rights(root):
    """Return every right of the release workflows, and each job's setting defaults."""
    workflows, actions = read_workflows(root)
    found, owners, defaults, shared = {}, {}, {}, {}
    started = [name for name, (_, triggers, _) in workflows.items() if triggers != {RUNNABLE}]
    for name in started:
        if name in RELEASE:
            shared.update(_shared_names(workflows, name))
        else:
            _outside(workflows, name, actions)
    for job in (job for name in started if name in RELEASE for job in Walk(workflows, name).jobs()):
        owner = job.file, job.key
        with _at(workflow=job.file, job=job.key):
            rights = Rights(job, actions)
            # Variants of one job share a right. Two jobs of one name could not.
            if any(owners.setdefault(right, owner) != owner for right in rights.uses):
                raise RefusalError("ambiguous-job")
        found = {**rights.uses, **found}
        place = job.workflow, job.path
        defaults[place] = {**defaults.get(place, {}), **rights.defaults}
    return Found(list(found.values()), defaults, shared, set(workflows))


def compare(found, rows):
    """Compare both directions; a difference at one step is a mismatch, not two strangers."""
    used = set(found)
    listed = {Use(*(row[field] for field in Use._fields)) for row in rows.values()}
    places = {}
    for side, uses in enumerate((used - listed, listed - used)):
        for use in uses:
            places.setdefault(use[:3], [0, 0])[side] += 1
    issues = set()
    for undeclared, stale in places.values():
        if undeclared and stale:
            issues.add("right-mismatch")
        if undeclared > stale:
            issues.add("undeclared-right")
        elif stale > undeclared:
            issues.add("stale-right")
    return issues, sorted(used - listed)


def policy(rows):
    """Judge how each row's right is shown; an unknown operation has no right to match."""
    issues = set()
    for row in rows.values():
        if row["operation"] not in manifest.PROOFS:
            continue
        probe, evidence, nt = manifest.PROOFS[row["operation"]]
        if (row["probe"], row["evidence"]) != (probe, evidence):
            issues.add("unknown-proof")
        if row["not_tried"] == manifest.ACCEPT and not nt:
            issues.add("try-required")
    return issues


def inventory(root, raw):
    """Return the list's rows, what the files use, every fault, and where a row is missing."""
    try:
        rows = manifest.entries(raw)
        found = effective_rights(root)
        if manifest.IMAGE["workflow"] in found.files:
            manifest.both_images(rows)
    except manifest.InventoryError:
        raise RefusalError("invalid-inventory") from None
    issues, missing = compare(found.uses, rows)
    where = [
        {
            **{field: getattr(use, field) for field in ("workflow", "job", "step")},
            "add": {
                field: getattr(use, field)
                for field in ("operation", "target", "credential", "environment")
            },
        }
        for use in missing
    ]
    new = {
        (entry, key): names
        for (entry, key), names in found.shared.items()
        if SHARED.get(entry, {}).get(key) != " ".join(names)
    }
    if new:
        issues.add("ambiguous-job")
    return rows, found, sorted(issues | policy(rows)), where + _places(new)


def _unique(pairs):
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise ValueError
    return fields


def _read_evidence(path):
    """Read the answers; a repeated key could hide one answer behind another."""
    try:
        raw = manifest.read_bytes(path)
        if len(raw) > MAX_EVIDENCE:
            raise ValueError
        document = json.loads(raw.decode("utf-8"), object_pairs_hook=_unique)
        required = {"repository", "ref", "workflow", "job", "manifest_sha256", "answers"}
        fields = document.keys()
        if not required <= fields <= required | {"head", "run", "attempt"}:
            raise ValueError
        answers = document.pop("answers")
        if not isinstance(answers, dict):
            raise ValueError
        if not all(isinstance(value, str) and value for value in document.values()):
            raise ValueError
    except (ValueError, AttributeError, TypeError, RecursionError, manifest.InventoryError):
        raise RefusalError("invalid-evidence") from None
    return document, answers


def _bind(args, document, digest):
    """Refuse an answer, or a run, that belongs to anything but the job asked about."""
    context = os.environ
    bound = (
        ("wrong-repository", "repository", args.repository, "GITHUB_REPOSITORY"),
        ("wrong-ref", "ref", args.ref, "GITHUB_REF"),
        ("wrong-job", "job", args.job, "GITHUB_JOB"),
    )
    for issue, field, expected, actual in bound:
        if document[field] != expected or context.get(actual) != expected:
            raise RefusalError(issue)
    # The runner names the workflow that was started, so a called one shows its caller here.
    runs_as = f"{args.repository}/{WORKFLOWS}/{args.workflow}@{args.ref}"
    if document["workflow"] != args.workflow or context.get("GITHUB_WORKFLOW_REF") != runs_as:
        raise RefusalError("wrong-workflow")
    if document["manifest_sha256"] != digest:
        raise RefusalError("manifest-changed")
    # An answer of another commit, run or attempt is not this one's. On a runner all three are
    # set, so an answer without them is refused there.
    for issue, field, actual in (
        ("wrong-head", "head", "GITHUB_SHA"),
        ("wrong-run", "run", "GITHUB_RUN_ID"),
        ("wrong-attempt", "attempt", "GITHUB_RUN_ATTEMPT"),
    ):
        if document.get(field, "") != context.get(actual, ""):
            raise RefusalError(issue)


def _outcome(outcome, cause):
    return {"outcome": outcome, "cause": cause}


def _judge_setting(row, default, answers):
    """Compare the effective value with the choice, and keep the value to ourselves."""
    value = os.environ.get(row["credential"]) or default
    if len(value) > MAX_SETTING or not value.isprintable():
        return _outcome("red", "invalid-setting-input")
    choice = row["choice"]
    if choice not in CHOICES:
        matches = value == choice
        return (
            _outcome("green", "effective-match") if matches else _outcome("red", "setting-differs")
        )
    head = os.environ.get("GITHUB_SHA")
    if not CHOICES[choice].fullmatch(value) or (choice == CANDIDATE_SHA and head and value != head):
        return _outcome("red", "setting-differs")
    return _judge_answer(row, answers)


def _judge_answer(row, answers):
    """Turn one structured observation into an outcome; it never names its own."""
    if row["id"] not in answers:
        return _outcome("missing", "no-answer")
    answer = answers[row["id"]]
    name = ANSWERS.get(row["evidence"], row["evidence"].replace("-", "_"))
    if not isinstance(answer, dict) or answer.keys() != {name} or type(answer[name]) is not bool:
        return _outcome("missing", "unreadable-answer")
    nt = manifest.PROOFS[row["operation"]][2]
    if not answer[name]:
        return _outcome("red", "read-denied" if nt else "try-failed")
    if not nt:
        return _outcome("green", "verified")
    accepted = row["not_tried"] == manifest.ACCEPT
    return _outcome("not-tried", "lesser-evidence-passed" if accepted else "not-accepted")


def _judge(row, defaults, answers):
    if row["operation"] == SETTING:
        return _judge_setting(row, defaults.get(row["credential"], ""), answers)
    if row["credential"] not in {TOKEN, ID_TOKEN, RUNTIME}:
        value = os.environ.get(row["credential"])
        if not value:
            return _outcome("missing", "secret-missing" if value is None else "secret-empty")
    return _judge_answer(row, answers)


def check(args, raw):
    """Judge one job's answers, and say whether every row of it may pass."""
    document, answers = _read_evidence(args.evidence)
    _bind(args, document, hashlib.sha256(raw).hexdigest())
    rows, found, issues, where = inventory(args.root, raw)
    place = (args.workflow, args.job)
    # Inside a called workflow the runner names the inner job. Where another job has that name too,
    # nothing tells the two apart, so neither is believed.
    if place in found.shared:
        where = _places({place: found.shared[place]})
        return {"rows": {}, "issues": ["ambiguous-job"], "where": where}, 2
    if issues:
        return {"rows": {}, "issues": issues, "where": where}, 2
    mine = {key: row for key, row in rows.items() if (row["workflow"], row["job"]) == place}
    if not mine:
        raise RefusalError("unknown-job")
    if not answers.keys() <= mine.keys():
        raise RefusalError("unknown-answer")
    judged = {key: _judge(row, found.defaults.get(place, {}), answers) for key, row in mine.items()}
    passing = {("green", "verified"), ("green", "effective-match")}
    passing.add(("not-tried", "lesser-evidence-passed"))
    failed = any(tuple(row.values()) not in passing for row in judged.values())
    return {"rows": judged, "issues": []}, int(failed)


class _Once(argparse.Action):
    """Take an option once: a second value would silently replace the first."""

    def __call__(self, parser, namespace, values, option_string=None):
        """Refuse the repetition."""
        given = namespace.__dict__.setdefault("given", set())
        if self.dest in given:
            parser.error("repeated option")
        given.add(self.dest)
        setattr(namespace, self.dest, values)


class _Parser(argparse.ArgumentParser):
    def error(self, _message) -> NoReturn:
        """Keep the arguments, which argparse would quote, out of the output."""
        raise RefusalError("invalid-arguments")


def _arguments():
    parser = _Parser(description=__doc__, allow_abbrev=False)
    commands = parser.add_subparsers(dest="command", required=True, parser_class=_Parser)
    compare_command = commands.add_parser("inventory", allow_abbrev=False)
    check_command = commands.add_parser("check", allow_abbrev=False)
    for command in (compare_command, check_command):
        command.add_argument(
            "--root", type=Path, action=_Once, default=Path(__file__).resolve().parents[1]
        )
    compare_command.add_argument("--manifest", type=Path, action=_Once)
    for name in ("workflow", "job", "repository", "ref"):
        check_command.add_argument("--" + name, action=_Once, required=True)
    check_command.add_argument("--evidence", type=Path, action=_Once, required=True)
    return parser.parse_args()


def _run():
    args = _arguments()
    path = getattr(args, "manifest", None) or args.root / WORKFLOWS / manifest.DEFAULT.name
    try:
        # One reading serves the digest and the rows, so the list cannot change in between.
        raw = manifest.read_bytes(path)
    except manifest.InventoryError:
        raise RefusalError("invalid-inventory") from None
    if args.command == CHECK:
        return check(args, raw)
    _, found, issues, where = inventory(args.root, raw)
    notes = _places(found.shared)
    return {"issues": issues, "where": where, "notes": notes}, 2 if issues else 0


def _shown(place):
    """Show a place only in the words that a row of the list could hold."""
    if isinstance(place, dict):
        return {key: _shown(value) for key, value in place.items()}
    return place if manifest.TEXT.fullmatch(place) else "(not shown)"


def main():
    """Print one JSON object and return its exit code."""
    try:
        answer, status = _run()
    except RefusalError as refusal:
        answer, status = {"rows": {}, "issues": [str(refusal)], "where": [refusal.where]}, 2
    except Exception:  # noqa: BLE001 - never show a private diagnostic
        answer, status = {"rows": {}, "issues": ["invalid-input"]}, 2
    for part in ("where", "notes"):
        places = [_shown(place) for place in answer.pop(part, []) if place]
        if places:
            answer[part] = places
    sys.stdout.write(json.dumps(answer, sort_keys=True) + "\n")
    return status


if __name__ == "__main__":
    sys.exit(main())
