"""Compare the release rights list with the workflow files, and judge one job's read answers.

``inventory`` derives every right from the workflow files and compares it with the list in both
directions. ``check`` judges the answers that one job's reads gave. Both only read, ask no service,
and print one JSON object made of row ids and fixed words: never a value, never a service's text.
"""

import argparse
import hashlib
import json
import os
import re
import sys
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
WRITE = "write"
READ_ALL = "read-all"
CONTENTS = "contents"
USES = "uses"
STEPS = "steps"
PERMISSIONS = "permissions"
ON = "on"
MERGE = "<<"
EMPTY = (False, "")
EITHER = "||"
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
# Workflows outside the list, each held to what it may use today. One more secret, environment or
# write permission there, or any of them in a file named nowhere, is refused until it is placed.
OUTSIDE = {
    "adapter-sign.yml": {
        "env release",
        "env adapter-scratch",
        "secret RELEASE_SIGNING_KEY",
        "secret HF_ADAPTER_TOKEN",
        "secret HF_ADAPTER_SCRATCH_TOKEN",
        "write contents",
        "write pull-requests",
        "write id-token",
        "write attestations",
    },
    "cla.yml": {"write actions", "write contents", "write pull-requests", "write statuses"},
    "forge-mac.yml": {"env release", *("secret " + name for name in APPLE)},
    "release-dry-run.yml": {"write issues", "write id-token", "write attestations"},
    "release-rights.yml": {"env release", "write packages"},
    "windows-qa.yml": {"write issues"},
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
    "./codex/.github/actions/setup-msvc-env": (),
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
# A write permission that no right of its job explains is a use nobody placed.
SCOPES = {
    "contents": {
        "read-draft-release",
        "create-draft",
        "attach-draft-asset",
        "edit-draft-notes",
        "create-version-tag",
        "publish-release",
        "replace-release-assets",
    },
    "packages": {"put-existing-hash-tag", "put-version-tag"},
    "actions": {"dispatch-workflow"},
    "id-token": {"mint-provenance-identity", "mint-pages-identity"},
    "attestations": {"store-provenance"},
    "pages": {"deploy-pages"},
}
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
INPUT = re.compile(r"\$\{\{\s*inputs\.([\w-]+)\s*\}\}")
CONDITIONAL = re.compile(r"\$\{\{\s*inputs\.([\w-]+)\s*&&\s*'([\w-]+)'\s*\|\|\s*''\s*\}\}")
SWITCH = re.compile(r"(!?)inputs\.([\w-]+)")
LOCAL = re.compile(r"\./\.github/workflows/([\w.-]+\.ya?ml)")


class RefusalError(Exception):
    """One fixed word for the output, and nothing of the input."""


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
    """One job as it runs for its caller."""

    workflow: str
    path: str
    body: dict
    shared: dict
    secrets: dict | None
    environment: str
    writes: frozenset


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
        raise RefusalError("unreadable-workflow") from None
    return found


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


def _input(name, call, parent):
    """Return what an input can be: a literal, or None where only the run knows it."""
    if call is None:
        return None
    given, declared = call
    value = given[name] if name in given else (declared.get(name) or {}).get("default", False)
    if isinstance(value, bool):
        return value
    if isinstance(value, str) and (match := INPUT.fullmatch(value)):
        return parent(match[1])
    if isinstance(value, str) and not EXPRESSION.search(value):
        return value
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


def _environment(value, lookup):
    """Return the job's environment; a condition that only the run knows counts as met."""
    name = value.get("name") if isinstance(value, dict) else value
    if name is None or name == "":
        return NONE
    if not isinstance(name, str):
        raise RefusalError("unresolved-workflow")
    if match := CONDITIONAL.fullmatch(name):
        return NONE if lookup(match[1]) in EMPTY else match[2]
    if EXPRESSION.search(name):
        raise RefusalError("unresolved-workflow")
    return name


def _permissions(job, document, ceiling):
    """Return the write permissions that the whole chain of callers leaves to a job."""
    own = job.get("permissions", document.get("permissions"))
    if own is None:
        return ceiling if ceiling is not None else frozenset()
    if isinstance(own, str):
        if own == READ_ALL:
            return frozenset()
        raise RefusalError("unresolved-workflow")
    writes = frozenset(scope for scope, level in own.items() if level == WRITE)
    return writes if ceiling is None else writes & ceiling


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

    def __init__(self, workflows, entry):
        """Start at ``entry`` with nothing handed in."""
        self.workflows = workflows
        self.entry = entry

    def jobs(self):
        """Yield each effective job of the entry."""
        yield from self._expand(self.entry, (), (self.entry,), None, None, None)

    def _expand(self, name, prefix, chain, secrets, ceiling, lookup):
        document = self.workflows[name][0]
        lookup = lookup or (lambda _: None)
        for key, body in document["jobs"].items():
            if _never_runs(body.get("if"), lookup):
                continue
            # A called workflow's only job is its caller; of several, each keeps its own name.
            path = (*prefix, key) if not prefix or len(document["jobs"]) > 1 else prefix
            writes = _permissions(body, document, ceiling)
            if USES not in body:
                environment = _environment(body.get("environment"), lookup)
                shared = {"env": document.get("env") or {}, "defaults": document.get("defaults")}
                yield Job(self.entry, "/".join(path), body, shared, secrets, environment, writes)
                continue
            match = LOCAL.fullmatch(body["uses"])
            if not match or match[1] in chain or match[1] not in self.workflows:
                raise RefusalError("unresolved-workflow")
            triggers = self.workflows[match[1]][2]
            declared = (triggers.get(RUNNABLE) or {}) if isinstance(triggers, dict) else {}
            call = (body.get("with") or {}, declared.get("inputs") or {})
            # What the call itself reads belongs to the calling job.
            settings = {
                k: v for k, v in body.items() if k not in {"secrets", "uses", "permissions"}
            }
            called = {"with": settings, "steps": []}
            yield Job(self.entry, "/".join(path), called, {}, secrets, NONE, frozenset())
            granted = None if PERMISSIONS not in {*body, *document} and ceiling is None else writes
            yield from self._expand(
                match[1],
                path,
                (*chain, match[1]),
                _passed_secrets(body, secrets),
                granted,
                lambda item, call=call, up=lookup: _input(item, call, up),
            )


def _step_name(step):
    if step.get("name"):
        return step["name"]
    if step.get("uses"):
        return step["uses"].partition("@")[0]
    return step.get("id") or "(unnamed)"


def _commands(step):
    """Join continued lines and drop comments."""
    text = re.sub(r"[\\`]\n\s*", " ", step.get("run") or "")
    return [line for line in text.splitlines() if not line.lstrip().startswith("#")]


class Rights:
    """Collect the rights of one effective job."""

    def __init__(self, job):
        """Read the job's own level first, then its steps in order."""
        self.job = job
        self.uses = {}
        self.defaults = {}
        self.secret_names = set()
        own = {key: value for key, value in job.body.items() if key != STEPS}
        level = [{"if": own.pop("if", None), **own}, job.shared]
        self.token_everywhere = False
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
        self.uses.setdefault(use[:2] + use[3:], use)

    def has(self, operations):
        """Say whether the job already holds one of these rights."""
        return any(use.operation in operations for use in self.uses.values())

    def _secret(self, name, step):
        """Resolve a name; a called job without an environment gets only what it was handed."""
        secrets = self.job.secrets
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

    def _step(self, step):
        name = _step_name(step)
        token = self._context(step, name)
        lines = _commands(step)
        before = self.secret_names and NOTARY_KEY in self.secret_names
        if before and any(NOTARIZE.search(line) for line in lines):
            self.add(name, "submit-notarization", "apple-notary", NOTARY_KEY)
        if step.get("uses"):
            self._action(step, name, token)
            return True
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

    def _action(self, step, name, token):
        action = step["uses"].partition("@")[0]
        given = step.get("with") or {}
        if action not in ACTIONS:
            raise RefusalError("unclassified-use")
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

    def _token(self, name, lines, foreign):
        """Place every command that uses the job's token; an unknown change is refused."""
        found = []
        for line in lines:
            changes = CHANGING_CALL.search(line) and not READING_CALL.search(line)
            if not foreign and (changes or UNPLACED.search(line)):
                raise RefusalError("unclassified-use")
            found += [(("dispatch-workflow", target),) for target in DISPATCH.findall(line)]
            found += [rights for pattern, rights in COMMANDS if re.search(pattern, line)]
        drafts = CONTENTS in self.job.writes
        releases = "read-draft-release" if drafts else "read-published-releases"
        for operation, target in (right for rights in found for right in rights):
            known = releases if operation == READ_RELEASES else operation
            self.add(name, known, target, TOKEN)
        return bool(found)

    def _level(self):
        """Judge what belongs to the job as a whole: its permissions and its environment."""
        for scope in self.job.writes:
            if scope not in SCOPES or not self.has(SCOPES[scope]):
                raise RefusalError("unclassified-use")
        # A secret of the environment shows by itself that the job got in; without one the
        # entry is a right of its own.
        if self.job.environment != NONE and not self.secret_names:
            pages = self.job.environment == PAGES
            operation = "enter-pages-environment" if pages else "enter-environment"
            self.add(JOB_LEVEL, operation, self.job.environment, TOKEN)


def _secrets_of(job):
    """Return the source names of every secret that one job reads."""
    parts = (job.body, job.shared, *(job.body.get(STEPS) or []))
    texts = [text for part in parts for text in _expressions(part)]
    names = {found.upper() for text in texts for found in SECRET.findall(text)} - {TOKEN}
    if job.secrets is None or job.environment != NONE:
        return names
    return {job.secrets.get(found) for found in names} - {None}


def _outside(workflows, name):
    """Hold a workflow outside the list to the secrets, environments and writes it has today."""
    used = set()
    for job in Walk(workflows, name).jobs():
        used |= {"secret " + found for found in _secrets_of(job)}
        used |= {"write " + scope for scope in job.writes}
        used |= {"env " + job.environment} - {"env " + NONE}
    if not used <= OUTSIDE.get(name, set()):
        raise RefusalError("unlisted-workflow")


def effective_rights(root):
    """Return every right of the release workflows, and each job's setting defaults."""
    workflows = read_workflows(root)
    found, defaults = [], {}
    for name, (_, triggers, _) in workflows.items():
        if triggers == {RUNNABLE}:
            continue
        if name not in RELEASE:
            _outside(workflows, name)
            continue
        for job in Walk(workflows, name).jobs():
            rights = Rights(job)
            found += rights.uses.values()
            defaults[name, job.path] = {**defaults.get((name, job.path), {}), **rights.defaults}
    if len(set(found)) != len(found):
        raise RefusalError("ambiguous-job")
    return found, defaults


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
    return issues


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
    """Return the list's rows, each job's setting defaults and every fault of the list."""
    try:
        rows = manifest.entries(raw)
    except manifest.InventoryError:
        raise RefusalError("invalid-inventory") from None
    found, defaults = effective_rights(root)
    return rows, defaults, sorted(compare(found, rows) | policy(rows))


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
    if document["workflow"] != args.workflow:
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
    rows, defaults, issues = inventory(args.root, raw)
    if issues:
        return {}, issues, 2
    place = (args.workflow, args.job)
    mine = {key: row for key, row in rows.items() if (row["workflow"], row["job"]) == place}
    if not mine:
        raise RefusalError("unknown-job")
    judged = {key: _judge(row, defaults.get(place, {}), answers) for key, row in mine.items()}
    passing = {("green", "verified"), ("green", "effective-match")}
    passing.add(("not-tried", "lesser-evidence-passed"))
    return judged, [], int(any(tuple(row.values()) not in passing for row in judged.values()))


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
        rows, issues, status = check(args, raw)
        return {"rows": rows, "issues": issues}, status
    issues = inventory(args.root, raw)[2]
    return {"issues": issues}, 2 if issues else 0


def main():
    """Print one JSON object and return its exit code."""
    try:
        answer, status = _run()
    except RefusalError as refusal:
        answer, status = {"rows": {}, "issues": [str(refusal)]}, 2
    except Exception:  # noqa: BLE001 - never show a private diagnostic
        answer, status = {"rows": {}, "issues": ["invalid-input"]}, 2
    sys.stdout.write(json.dumps(answer, sort_keys=True) + "\n")
    return status


if __name__ == "__main__":
    sys.exit(main())
