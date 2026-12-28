#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=shared kit=none hosted=true tools=python3.11
# covers: the winget job of release.yml, run as it stands on the latest published release and the public WinGet request.
# Every read is a real public one; every write is kept here and sent nowhere. The credentialed refresh is an owner step.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 945 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# Public GitHub or the package index out of reach: no answer about the job yet.
no_answer() {
    printf 'Hosted evidence pending: %s\n' "$1"
    rm -rf -- "$fixture" || exit 1
    trap - EXIT
    exit 75
}
prepare_run_python jsonschema > /dev/null || no_answer 'the Python packages could not be fetched'

mkdir -p "$fixture/bin" || exit 1
# The workflow's `gh`: reads go to the public API without any token, writes only to writes.jsonl.
cat > "$fixture/bin/gh" <<'PY'
#!/usr/bin/env python3
import json
import os
import subprocess
import sys
from pathlib import Path

state = Path(os.environ["RUN_STATE"])


def fetch(url):
    done = subprocess.run(
        ["curl", "-q", "--fail", "--silent", "--show-error", "--location", "--max-time", "30", url],
        stdout=subprocess.PIPE, check=False,
    )
    if done.returncode:
        with (state / "unreachable").open("a", encoding="utf-8") as log:
            log.write(f"{url} (curl {done.returncode})\n")
        sys.exit(1)
    return done.stdout


args = sys.argv[1:]
if args[:2] == ["release", "download"]:
    tag, options = args[2], dict(zip(args[3::2], args[4::2]))
    name = options["--pattern"]
    text = fetch(f"https://github.com/{options['--repo']}/releases/download/{tag}/{name}").decode()
    if os.environ.get("RUN_SPOIL_SUMS"):
        text = "".join(("0" * 64) + line[64:] for line in text.splitlines(keepends=True))
    Path(name).write_text(text, encoding="utf-8")
    sys.exit(0)
if args[0] != "api":
    sys.exit(f"unexpected gh call: {args}")
method, path = (args[2], args[3]) if args[1] == "--method" else ("GET", args[1])
if method == "GET":
    sys.stdout.buffer.write(fetch(f"https://api.github.com/{path}"))
    sys.exit(0)
data = json.load(sys.stdin)
with (state / "writes.jsonl").open("a", encoding="utf-8") as log:
    log.write(json.dumps([method, path, data]) + "\n")
print(json.dumps({"sha": "f" * 40, "title": data.get("title"), "html_url": "https://example.invalid/request"}))
PY
chmod +x "$fixture/bin/gh" || exit 1

rc=0
PATH="$fixture/bin:$PATH" python3 - "$RUN_REPO" "$fixture" "$RUN_EVIDENCE" <<'PY' || rc=$?
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

import jsonschema
import yaml

repo, fixture, evidence = map(Path, sys.argv[1:])
ROOT = "manifests/d/Dreamference/Ragon"
UPSTREAM = "microsoft/winget-pkgs"
state = fixture / "state"
state.mkdir()


def need(holds, what):
    if not holds:
        print(f"FAILED: {what}")
        sys.exit(1)
    print(f"ok: {what}")


def read(path):
    done = subprocess.run(["gh", "api", path], env={**os.environ, "RUN_STATE": str(state)},
                          stdout=subprocess.PIPE, check=False)
    if done.returncode:
        print("Hosted evidence pending: public GitHub did not answer " + path)
        sys.exit(75)
    return json.loads(done.stdout)


workflow = yaml.safe_load((repo / ".github/workflows/release.yml").read_text(encoding="utf-8"))
job = workflow["jobs"].get("winget")
need(job is not None, "a release has a WinGet job")
need("winget_refresh" in workflow[True]["workflow_dispatch"]["inputs"], "the request can be refreshed by hand")
gate, make, send = job["steps"]
need("winget-config.outputs.enabled == 'true'" in make["if"] and "winget-manifests.outputs.ready == 'true'" in send["if"],
     "nothing is made without the token and nothing is sent without manifests")

release = read("repos/dreamference/ragon/releases/latest")
tag = release["tag_name"]
version = tag.removeprefix("v")
request = read(f"repos/{UPSTREAM}/pulls/489142")
pending = request["state"] == "open"
fork = request["head"]["repo"]["full_name"] if pending else "example/winget-pkgs"
print(f"latest release {version}; public request 489142 is {request['state']}: {request['title']}")


def step(name, body, folder, **env):
    """A step as GitHub's Linux runner starts it; (exit status, its log, its outputs)."""
    folder.mkdir(exist_ok=True)
    output = folder / f"{name}.output"
    output.write_text("")
    base = {k: v for k, v in os.environ.items() if k not in ("GH_TOKEN", "GITHUB_TOKEN")}
    done = subprocess.run(
        ["bash", "-e", "-c", body["run"]], cwd=folder, text=True, check=False,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        env={**base, "GITHUB_REPOSITORY": "dreamference/ragon", "GITHUB_OUTPUT": str(output), "VERSION": version,
             "TAG": tag, "RUN_STATE": str(state), **env},
    )
    (evidence / f"{folder.name}-{name}.log").write_text(done.stdout, encoding="utf-8")
    if (state / "unreachable").exists():
        print("Hosted evidence pending: " + (state / "unreachable").read_text().splitlines()[0])
        sys.exit(75)
    return done.returncode, done.stdout, output.read_text().split()


rc, said, out = step("gate", gate, fixture / "no-token", WINGET_TOKEN="", WINGET_FORK=fork)
need(rc == 0 and out == [] and "Skipping WinGet publication: WINGET_TOKEN is not set." in said,
     "without the token the job says so, publishes nothing and does not fail the release")

work = fixture / "publish"
rc, said, out = step("gate", gate, work, WINGET_TOKEN="stand-in", WINGET_FORK=fork)
need(rc == 0 and out == ["enabled=true"], "with a token and the fork the job goes on")
rc, said, out = step("manifests", make, work, WINGET_REFRESH="true")
need(rc == 0 and out == ["ready=true"], f"the manifests of {version} are made from the published release")

digests = {asset["name"]: asset["digest"] for asset in release["assets"]}
kinds = {}
for path in (work / "winget-manifests").glob("*.yaml"):
    manifest = yaml.safe_load(path.read_text(encoding="utf-8"))
    kind = manifest["ManifestType"]
    schema = json.loads((repo / f"tests/fixtures/winget/{kind}.1.12.0.schema.json").read_text(encoding="utf-8"))
    jsonschema.validate(manifest, schema)
    need(manifest["PackageVersion"] == version, f"the {kind} manifest fits WinGet's schema and names {version}")
    kinds[kind] = manifest
    shutil.copy(path, evidence)
need(sorted(kinds) == ["defaultLocale", "installer", "version"], "all three manifests are there")
for item in kinds["installer"]["Installers"]:
    name = item["InstallerUrl"].rsplit("/", 1)[1]
    need(digests[name] == "sha256:" + item["InstallerSha256"].lower(), f"{name} has the published checksum")
    subprocess.run(["curl", "-q", "--fail", "--silent", "--head", "--location", "--max-time", "30",
                    "--output", os.devnull, item["InstallerUrl"]], check=True)
need(len(kinds["installer"]["Installers"]) == 2, "both Windows installers are offered and can be fetched")

rc, said, out = step("submit", send, work, WINGET_FORK=fork)
need(rc == 0 and "WinGet submission: " in said, "the request step ends well")
writes = [json.loads(line) for line in (state / "writes.jsonl").read_text().splitlines()]
(evidence / "writes.json").write_text(json.dumps(writes, indent=1), encoding="utf-8")
tree = next(data["tree"] for method, path, data in writes if path == f"repos/{fork}/git/trees")
sent = {entry["path"] for entry in tree if entry.get("content")}
need(sent == {f"{ROOT}/{version}/{path.name}" for path in (work / "winget-manifests").glob("*.yaml")},
     f"the request gets the three manifests of {version}")
if pending:
    listed = read(f"repos/{UPSTREAM}/pulls/489142/files?per_page=100")
    old = {f["filename"] for f in listed if f["filename"].startswith(ROOT + "/")} - sent
    need({entry["path"] for entry in tree if entry.get("sha", "") is None} == old,
         f"the {len(old)} manifests of the older version are taken out of the pending request")
    moved = [data for method, path, data in writes if method == "PATCH" and "/git/refs/heads/" in path]
    need([item["force"] for item in moved] == [False], "the pending request's own branch moves on, without force")
    titles = [data["title"] for method, path, data in writes if method == "PATCH" and path.endswith("/pulls/489142")]
    need((titles or [request["title"]])[-1].endswith(f" version {version}"), f"the request's title names {version}")
else:
    need(any(path == f"repos/{UPSTREAM}/pulls" and data["title"].endswith(f" version {version}")
             for _, path, data in writes), f"a new request for {version} is opened")

rc, said, out = step("manifests", make, fixture / "spoiled", WINGET_REFRESH="true", RUN_SPOIL_SUMS="1")
need(rc != 0 and out == [], "a checksum that does not match the published file stops the publication")
print("Not judged here: the credentialed refresh of the public request (owner step).")
PY
[[ $rc != 75 ]] || no_answer 'public GitHub did not answer'
[[ $rc == 0 ]] || exit 1
finish_run
