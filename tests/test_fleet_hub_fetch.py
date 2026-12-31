"""`node provision --model-source hf`: the node downloads public weights, this machine checks them.

No network, ssh or rsync: the session is a stand-in holding the "remote" files as a dictionary.
"""

import hashlib
import re
import shutil
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace
from typing import ClassVar

import pytest

from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.node import node_provisioner
from dreamference.node.fleet_hub_fetch import DOWNLOAD_SCRIPT, HF_ATTEMPTS, FleetHubFetch
from dreamference.node.fleet_model_plan import FleetModelPlan
from dreamference.node.node_provisioner import NodeProvisioner
from dreamference.node.node_serve import NodeServe

REVISION = "a" * 40
FOLDER = "models--org--m"
BIG = b"weights" * 100
BIG_SHA = hashlib.sha256(BIG).hexdigest()


@pytest.fixture
def hub(tmp_path):
    root = tmp_path / "hub" / FOLDER
    (root / "blobs").mkdir(parents=True)
    (root / "snapshots" / REVISION).mkdir(parents=True)
    (root / "refs").mkdir()
    (root / "refs" / "main").write_text(REVISION, encoding="utf-8")
    (root / "blobs" / BIG_SHA).write_bytes(BIG)
    (root / "snapshots" / REVISION / "model.safetensors").symlink_to(f"../../blobs/{BIG_SHA}")
    (root / "snapshots" / REVISION / "config.json").write_text('{"a": 1}', encoding="utf-8")
    (root / "snapshots" / REVISION / "tokenizer.json").write_text("{}", encoding="utf-8")
    return tmp_path / "hub"


def completed(code=0, out="", err=""):
    return subprocess.CompletedProcess([], code, out, err)


# What the recipient reads when it looks up its way to the donor: `ip -4 -o route get` for the
# address mDNS gave, then `ip -4 -o addr show`. The donor is on the same LAN, no router between.
LAN_ROUTE = (
    "192.168.50.11 dev enP7s7 src 192.168.50.12 uid 1000 \\    cache \n"
    "2: enP7s7    inet 192.168.50.12/24 brd 192.168.50.255 scope global enP7s7\\       valid_lft forever\n"
    "3: wlP9s9    inet 192.168.1.20/24 brd 192.168.1.255 scope global wlP9s9\\       valid_lft forever\n"
)


def lan_answer(script):
    """Answer the LAN copy's two probes (the recipient's route, the donor's rrsync), or None."""
    if "getent ahostsv4" in script:
        return completed(0, LAN_ROUTE)
    if "command -v rrsync" in script:
        return completed(0, "/usr/bin/rrsync\n")
    return None


class RemoteSession:
    """Holds what the node has: `files` maps a snapshot path to its sha256."""

    host = "house-1"

    def __init__(self, files=None, downloads=(0,), gives=None):
        self.files = dict(files or {})
        self.downloads = list(downloads)
        self.gives = gives or {}  # what a successful download puts there
        self.commands = []
        self.rsyncs = []
        self.sha_files = None

    def run(self, script, input_text=None, timeout=None, **kwargs):
        self.commands.append(script)
        if "snapshot_download" in script:
            code = self.downloads.pop(0) if len(self.downloads) > 1 else self.downloads[0]
            if code == 0:
                self.files.update(self.gives)
            return completed(code, "", "boom")
        if "sha256sum" in script:
            wanted = input_text.split()
            return completed(
                0, "".join(f"{self.files[n]}  {n}\n" for n in wanted if n in self.files)
            )
        return completed(0)

    def rsync(self, source, destination, attempts=1, wait_s=20.0, files=None):
        self.rsyncs.append((destination, files))
        for name in files:
            if name.startswith("snapshots/"):
                relative = name.split("/", 2)[2]
                real = (Path(source) / name).resolve()
                self.files[relative] = (
                    real.name
                    if len(real.name) == 64
                    else hashlib.sha256(real.read_bytes()).hexdigest()
                )
        return completed(0)


def fetcher(hub, session):
    sleeps = []
    return FleetHubFetch(session, "/remote/hub", hub, sleep=sleeps.append), sleeps


CONFIG_SHA = hashlib.sha256(b'{"a": 1}').hexdigest()
TOKENIZER_SHA = hashlib.sha256(b"{}").hexdigest()
COMPLETE = {
    "model.safetensors": BIG_SHA,
    "config.json": CONFIG_SHA,
    "tokenizer.json": TOKENIZER_SHA,
}


def test_the_manifest_names_large_files_by_their_blob_and_hashes_the_small_ones(hub):
    fetch, _ = fetcher(hub, RemoteSession())
    revision, files = fetch.manifest(FOLDER)
    assert revision == REVISION
    assert files == COMPLETE
    assert fetch.manifest("models--org--none") is None


def test_fleet_hub_fetch_manifest_returns_none_when_no_revision_resolves(hub, monkeypatch):
    """Multiple snapshots, no pin match, no refs/main: manifest gives up."""
    from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry

    monkeypatch.setattr(ModelMatrixRegistry, "pinned_revision", classmethod(lambda cls, _k: None))
    # A second snapshot dir so len(names) > 1, making the fallback yield "".
    (hub / FOLDER / "snapshots" / ("b" * 40)).mkdir()
    (hub / FOLDER / "refs" / "main").unlink()
    fetch, _ = fetcher(hub, RemoteSession())
    assert fetch.manifest(FOLDER) is None


def test_fleet_hub_fetch_manifest_skips_directories_inside_the_snapshot(hub):
    """A directory inside the snapshot is listed but skipped."""
    sub = hub / FOLDER / "snapshots" / REVISION / "nested"
    sub.mkdir()
    (sub / "inner.bin").write_bytes(b"data")
    fetch, _ = fetcher(hub, RemoteSession())
    revision, files = fetch.manifest(FOLDER)
    assert revision == REVISION
    # "nested" is a dir (skipped); "nested/inner.bin" is a real file (hashed).
    assert "nested" not in files
    assert "nested/inner.bin" in files
    assert files["nested/inner.bin"] == hashlib.sha256(b"data").hexdigest()


def test_fleet_hub_fetch_manifest_rejects_broken_symlinks(hub):
    """A symlink whose target does not exist invalidates the source."""
    broken = hub / FOLDER / "snapshots" / REVISION / "ghost.safetensors"
    broken.symlink_to("../../blobs/does-not-exist")
    fetch, _ = fetcher(hub, RemoteSession())
    assert fetch.manifest(FOLDER) is None


def test_files_the_hub_gave_unchanged_cost_nothing_from_here(hub):
    session = RemoteSession(gives=COMPLETE)
    outcome = fetcher(hub, session)[0].ensure(FOLDER)
    assert outcome["ok"] and outcome["sent"] == 0 and session.rsyncs == []
    download = next(c for c in session.commands if "snapshot_download" in c)
    assert "org/m" in download and REVISION in download and "/remote/hub" in download


def test_a_verified_cache_needs_no_hub_or_copy(hub):
    session = RemoteSession(files=COMPLETE, downloads=(1,))
    outcome = fetcher(hub, session)[0].ensure(FOLDER)
    assert outcome["ok"] and outcome["sent"] == 0
    assert not any("snapshot_download" in command for command in session.commands)
    assert session.rsyncs == []


@pytest.mark.parametrize("missing", ["model.safetensors", "tokenizer.json"])
def test_a_directory_without_a_checkpoint_is_not_a_manifest(hub, missing):
    (hub / FOLDER / "snapshots" / REVISION / missing).unlink()
    fetch, _ = fetcher(hub, RemoteSession())
    assert fetch.manifest(FOLDER) is None


def test_hub_inventory_rejects_an_incomplete_download_without_a_sender(monkeypatch, hub, capsys):
    import huggingface_hub

    snapshot = hub / FOLDER / "snapshots" / REVISION
    monkeypatch.setattr(huggingface_hub, "snapshot_download", lambda **kwargs: str(snapshot))
    inventory = SimpleNamespace(
        sha=REVISION,
        siblings=[SimpleNamespace(rfilename="missing.json", size=2, lfs=None)],
    )
    monkeypatch.setattr(
        huggingface_hub, "HfApi", lambda: SimpleNamespace(model_info=lambda *args, **kw: inventory)
    )
    monkeypatch.setattr(sys, "argv", ["download", "org/m", REVISION, str(hub), "1"])
    with pytest.raises(SystemExit) as exc:
        exec(compile(DOWNLOAD_SCRIPT, "<fleet download>", "exec"), {})
    assert exc.value.code == 1
    assert "missing.json: missing or wrong size" in capsys.readouterr().err


def test_a_file_that_differs_from_the_hub_is_sent_with_its_blob_and_checked_again(hub):
    session = RemoteSession(gives={**COMPLETE, "config.json": "0" * 64})
    outcome = fetcher(hub, session)[0].ensure(FOLDER)
    assert outcome == {"ok": True, "hub_failed": False, "sent": 1, "why": ""}
    destination, files = session.rsyncs[0]
    assert destination == f"/remote/hub/{FOLDER}"
    assert files == [f"snapshots/{REVISION}/config.json"]


def test_a_repository_the_hub_does_not_have_is_sent_whole(hub):
    session = RemoteSession(downloads=(3,))
    outcome = fetcher(hub, session)[0].ensure(FOLDER)
    assert outcome["ok"] and outcome["sent"] == 3
    assert f"blobs/{BIG_SHA}" in session.rsyncs[0][1]
    assert f"snapshots/{REVISION}/model.safetensors" in session.rsyncs[0][1]


def test_a_dropping_line_is_retried_and_then_given_up(hub):
    session = RemoteSession(downloads=(1, 255, 0), gives=COMPLETE)
    fetch, sleeps = fetcher(hub, session)
    assert fetch.ensure(FOLDER)["ok"] and len(sleeps) == 2
    dead = RemoteSession(downloads=(1,))
    fetch, sleeps = fetcher(hub, dead)
    outcome = fetch.ensure(FOLDER)
    assert not outcome["ok"] and outcome["hub_failed"] and dead.rsyncs == []
    assert len(sleeps) == HF_ATTEMPTS - 1


def test_a_file_that_still_differs_after_the_copy_fails_the_folder(hub):
    session = RemoteSession(gives={**COMPLETE, "config.json": "0" * 64})
    session.rsync = lambda *a, **k: completed(0)  # sends nothing that sticks
    outcome = fetcher(hub, session)[0].ensure(FOLDER)
    assert not outcome["ok"] and "config.json" in outcome["why"]


def keygen(script, key="ssh-ed25519 AAAAkey"):
    """The recipient's answer to the LAN copy's key generation, with the comment the script asked for."""
    token = script.split(" -C ")[1].split()[0]
    return completed(0, f"/tmp/work\n{key} {token}\n")


def test_the_lan_copy_authorises_an_ephemeral_key_pins_the_host_key_and_always_cleans_up(hub):
    recipient, donor = RemoteSession(), RemoteSession()
    donor.host = "house-2"

    def recipient_run(script, input_text=None, timeout=None, **kwargs):
        recipient.commands.append(script)
        if lan_answer(script):
            return lan_answer(script)
        if "ssh-keygen" in script:
            return keygen(script)
        return completed(0)

    def donor_run(script, input_text=None, timeout=None, **kwargs):
        donor.commands.append(script)
        if lan_answer(script):
            return lan_answer(script)
        return (
            completed(0, "ssh-ed25519 AAAAhost root@x\n")
            if "ssh_host_ed25519" in script
            else completed(0)
        )

    recipient.run, donor.run = recipient_run, donor_run
    fetch, _ = fetcher(hub, recipient)
    assert fetch.lan_copy(FOLDER, donor, "spark-1a2b.local", "owner", "/donor/hub")
    authorise = next(c for c in donor.commands if "authorized_keys" in c and "printf" in c)
    # restricted and expiring on its own, so a removal that never arrives leaves no lasting key
    assert "restrict,expiry-time=" in authorise and "ssh-ed25519 AAAAkey" in authorise
    assert "date -d '+7 hours' +%Y%m%d%H%M" in authorise
    # a BSD donor (macOS) has no `date -d`: the same expiry comes from `date -v`
    assert "2>/dev/null || date -v+7H +%Y%m%d%H%M" in authorise
    copy = next(c for c in recipient.commands if "rsync" in c)
    assert "spark-1a2b.local ssh-ed25519 AAAAhost" in copy and "StrictHostKeyChecking=yes" in copy
    assert "owner@spark-1a2b.local:./" in copy
    # a link the donor sends that points outside the folder is not created here
    assert "--safe-links" in copy
    # BSD sed needs a backup suffix; the leftover file is removed so no copy of the key list stays
    assert any(
        "sed -i.bak" in c and "ragon-lan-copy-" in c and "rm -f ~/.ssh/authorized_keys.bak" in c
        for c in donor.commands
    )
    assert any(c.startswith("rm -rf") for c in recipient.commands)
    # a failed copy still removes the key
    recipient_run_ok = recipient_run
    recipient.run = lambda script, **k: (
        completed(1) if "rsync" in script else recipient_run_ok(script, **k)
    )
    donor.commands.clear()
    assert not fetch.lan_copy(FOLDER, donor, "spark-1a2b.local", "owner", "/donor/hub")
    assert any("sed -i" in c for c in donor.commands)


def test_a_donor_cannot_reach_the_recipients_shell_through_its_host_key(hub):
    recipient, donor = RemoteSession(), RemoteSession()

    def recipient_run(script, input_text=None, timeout=None, **kwargs):
        recipient.commands.append(script)
        if lan_answer(script):
            return lan_answer(script)
        if "ssh-keygen" in script:
            return keygen(script)
        return completed(0)

    def donor_run(script, input_text=None, timeout=None, **kwargs):
        donor.commands.append(script)
        if lan_answer(script):
            return lan_answer(script)
        if "ssh_host_ed25519" in script:
            return completed(0, "ssh-ed25519 AAAA;touch${IFS}/tmp/owned root@x\n")
        return completed(0)

    recipient.run, donor.run = recipient_run, donor_run
    fetch, _ = fetcher(hub, recipient)
    assert not fetch.lan_copy(FOLDER, donor, "spark-1a2b.local", "owner", "/donor/hub")
    assert not any("owned" in c for c in recipient.commands)
    # refused before the donor authorised anything, and the removal still runs
    assert not any("printf" in c and "authorized_keys" in c for c in donor.commands)
    assert any("sed -i" in c for c in donor.commands)


def test_a_lan_copy_key_whose_removal_fails_is_named_in_a_warning(hub, caplog):
    recipient, donor = RemoteSession(), RemoteSession()

    def recipient_run(script, input_text=None, timeout=None, **kwargs):
        if lan_answer(script):
            return lan_answer(script)
        if "ssh-keygen" in script:
            return keygen(script)
        return completed(0)

    def donor_run(script, input_text=None, timeout=None, **kwargs):
        if lan_answer(script):
            return lan_answer(script)
        if "ssh_host_ed25519" in script:
            return completed(0, "ssh-ed25519 AAAAhost root@x\n")
        return completed(255) if "sed -i" in script else completed(0)

    recipient.run, donor.run = recipient_run, donor_run
    fetch, _ = fetcher(hub, recipient)
    with caplog.at_level("WARNING"):
        assert fetch.lan_copy(FOLDER, donor, "spark-1a2b.local", "owner", "/donor/hub")
    assert "ragon-lan-copy-" in caplog.text and "spark-1a2b.local" in caplog.text


def test_a_lan_copy_authorises_only_a_key_the_removal_will_find(hub):
    # The key is removed from the donor by its comment; a recipient that answered with another
    # comment, or more than a key, would keep a login on the donor until the key expired.
    for answer in (
        lambda script: completed(0, "/tmp/work\nssh-ed25519 AAAAkey someone-else\n"),
        lambda script: completed(0, "/tmp/work\nssh-ed25519 AAAAkey\n"),
        lambda script: keygen(script, key="ssh-rsa AAAAkey"),
        lambda script: keygen(script, key='from="*" ssh-ed25519 AAAAkey'),
    ):
        recipient, donor = RemoteSession(), RemoteSession()

        def recipient_run(script, input_text=None, timeout=None, answer=answer, **kwargs):
            return answer(script) if "ssh-keygen" in script else completed(0)

        def donor_run(script, input_text=None, timeout=None, donor=donor, **kwargs):
            donor.commands.append(script)
            if "ssh_host_ed25519" in script:
                return completed(0, "ssh-ed25519 AAAAhost root@x\n")
            return completed(0)

        recipient.run, donor.run = recipient_run, donor_run
        fetch, _ = fetcher(hub, recipient)
        assert not fetch.lan_copy(FOLDER, donor, "spark-1a2b.local", "owner", "/donor/hub")
        assert not any("printf" in c and "authorized_keys" in c for c in donor.commands)


def lan_sessions(hub, route=LAN_ROUTE, rrsync="/usr/bin/rrsync\n", home=None):
    """A recipient and a donor that answer every LAN copy command, the probes as given.

    With `home`, the donor's key commands run in a real shell whose home is that folder, and
    `donor.keys` holds its authorized_keys as each command left it.
    """
    recipient, donor = RemoteSession(), RemoteSession()
    donor.keys = []

    def recipient_run(script, input_text=None, timeout=None, **kwargs):
        recipient.commands.append(script)
        if "getent ahostsv4" in script:
            return completed(0 if route else 2, route)
        if "ssh-keygen" in script:
            token = script.split(" -C ", 1)[1].split()[0]
            return completed(0, f"/tmp/work\nssh-ed25519 AAAAkey {token}\n")
        return completed(0)

    def donor_run(script, input_text=None, timeout=None, **kwargs):
        donor.commands.append(script)
        if "command -v rrsync" in script:
            return completed(0 if rrsync else 1, rrsync)
        if "ssh_host_ed25519" in script:
            return completed(0, "ssh-ed25519 AAAAhost root@x\n")
        if home is None:
            return completed(0)
        env = {"PATH": "/usr/bin:/bin", "HOME": str(home)}
        done = subprocess.run(["/bin/sh", "-c", script], env=env, capture_output=True, text=True)
        donor.keys.append((home / ".ssh" / "authorized_keys").read_text(encoding="utf-8"))
        return done

    recipient.run, donor.run = recipient_run, donor_run
    fetch, _ = fetcher(hub, recipient)
    return fetch, recipient, donor


def authorised_lines(donor):
    return [c for c in donor.commands if "printf" in c and "authorized_keys" in c]


def test_the_lan_copy_key_only_reads_the_folder_and_only_from_the_lan(hub, tmp_path):
    fetch, recipient, donor = lan_sessions(hub, home=tmp_path)
    assert fetch.lan_copy(FOLDER, donor, "spark-1a2b.local", "owner", "/donor/hub")
    (line,) = donor.keys[0].splitlines()
    options, public = line.rsplit(" ", 3)[0], " ".join(line.rsplit(" ", 3)[1:])
    assert re.fullmatch(r"ssh-ed25519 AAAAkey ragon-lan-copy-[0-9a-f]+", public)
    assert options.startswith('restrict,expiry-time="') and options.endswith(
        # the key runs rrsync read-only on the one folder, whatever command its holder asks for,
        # and is accepted only from the recipient's own LAN, looked up now by the donor's mDNS name
        '",from="192.168.50.0/24",command="/usr/bin/rrsync -ro /donor/hub/models--org--m"'
    )
    assert donor.keys[-1] == ""
    assert any("getent ahostsv4 spark-1a2b.local" in c for c in recipient.commands)
    copy = next(c for c in recipient.commands if "rsync -aH" in c)
    assert "ssh -4 " in copy and "owner@spark-1a2b.local:./" in copy and "/donor/hub" not in copy


@pytest.mark.parametrize(
    "route",
    [
        "",
        "192.168.50.11 via 192.168.1.1 dev wlP9s9 src 192.168.1.20 uid 1000\n"
        "3: wlP9s9    inet 192.168.1.20/24 brd 192.168.1.255 scope global wlP9s9\n",
        "192.168.50.11 dev enP7s7 src 192.168.50.12 uid 1000\n",
    ],
    ids=["not resolved", "through a router", "no address on the device"],
)
def test_a_donor_that_is_not_on_the_recipients_lan_gets_no_key(hub, route, caplog):
    fetch, recipient, donor = lan_sessions(hub, route=route)
    with caplog.at_level("WARNING"):
        assert not fetch.lan_copy(FOLDER, donor, "spark-1a2b.local", "owner", "/donor/hub")
    assert not authorised_lines(donor) and not any("ssh-keygen" in c for c in recipient.commands)
    assert "spark-1a2b.local" in caplog.text and "192.168" not in caplog.text


def test_a_donor_without_rrsync_gets_no_key(hub, caplog):
    fetch, _, donor = lan_sessions(hub, rrsync="")
    with caplog.at_level("WARNING"):
        assert not fetch.lan_copy(FOLDER, donor, "spark-1a2b.local", "owner", "/donor/hub")
    assert not authorised_lines(donor) and "rrsync" in caplog.text


@pytest.mark.parametrize(
    ("donor_hub", "folder"),
    [
        ("/donor/hub x", FOLDER),
        ('/donor/hub"', FOLDER),
        ("/donor/hub", "../.ssh"),
        ("relative/hub", FOLDER),
        ("/donor/../hub", FOLDER),
        ("/donor/hub", ".."),
    ],
)
def test_a_folder_that_is_not_a_plain_path_gets_no_key(hub, donor_hub, folder):
    fetch, _, donor = lan_sessions(hub)
    assert not fetch.lan_copy(folder, donor, "spark-1a2b.local", "owner", donor_hub)
    assert not authorised_lines(donor)


@pytest.mark.parametrize(
    ("probe", "network"),
    [
        (LAN_ROUTE, "192.168.50.0/24"),
        ("", None),
        ("192.168.50.11 via 192.168.50.1 dev enP7s7 src 192.168.50.12\n" + LAN_ROUTE, None),
        ("local 192.168.50.12 dev lo src 192.168.50.12 uid 1000\n", None),
        (
            "192.168.50.11 dev enP7s7 src 192.168.50.12\n2: enP7s7    inet 192.168.50.12/32 scope global\n",
            None,
        ),
    ],
    ids=["same LAN", "nothing", "router", "itself", "no subnet"],
)
def test_the_lan_is_read_from_the_route_to_the_donor(probe, network):
    assert FleetHubFetch.lan_network(probe) == network


# -- the provisioner -------------------------------------------------------------------------------


class FakeFetch:
    outcomes: ClassVar[dict] = {}
    copies: ClassVar[list] = []
    downloads: ClassVar[list] = []
    repo_of = FleetHubFetch.repo_of

    def __init__(self, session, remote_hub, hub, *, draft_folder=""):
        self.session = session
        self.hub = hub

    def manifest(self, folder):
        if (self.hub / folder / "snapshots").is_dir():
            return REVISION, {"model.safetensors": BIG_SHA}
        return None

    def ensure(self, folder, attempts=30):
        return dict(self.outcomes[self.session.host])

    def lan_copy(self, folder, donor, donor_name, donor_user, donor_hub):
        FakeFetch.copies.append((self.session.host, donor.host, donor_name, donor_user, donor_hub))
        return True

    def verify(self, folder, *, check_ref=False):
        return self.manifest(folder) is not None and (
            self.session.host not in self.outcomes
            or any(copy[0] == self.session.host for copy in self.copies)
        )

    def download(self, repo, revision, *, verify_inventory=False):
        assert verify_inventory
        FakeFetch.downloads.append((self.session.host, repo))
        return 0


def provisioner(monkeypatch, tmp_path, outcomes):
    FakeFetch.outcomes, FakeFetch.copies, FakeFetch.downloads = outcomes, [], []
    monkeypatch.setattr(node_provisioner, "FleetHubFetch", FakeFetch)
    monkeypatch.setattr(
        FleetModelPlan,
        "local_folders",
        classmethod(lambda cls, folders: [tmp_path / f for f in folders]),
    )
    monkeypatch.setattr(FleetModelPlan, "hub", classmethod(lambda cls: tmp_path))
    run = NodeProvisioner.__new__(NodeProvisioner)
    run.options = {"model_source": "hf"}
    run.user, run.users, run.sessions, run.connect = "owner", {}, {}, {}
    run.results = {}
    run.plan = {"folders": [FOLDER], "copy_images": [], "pull_images": []}
    run.model = "model"
    monkeypatch.setattr(run, "_images", lambda *args: True)
    for name in ("house-1", "house-2"):
        session = type("S", (), {"host": name})()
        run.sessions[name] = session
        run.results[name] = {
            "host": name,
            "done": [],
            "probe": {"hub": f"/h/{name}", "hostname": f"spark-{name}", "searxng": "true"},
        }
    return run


def test_hf_source_never_rsyncs_the_weights_and_marks_the_machine_as_a_donor(monkeypatch, tmp_path):
    run = provisioner(
        monkeypatch, tmp_path, {"house-1": {"ok": True, "hub_failed": False, "sent": 2, "why": ""}}
    )
    (tmp_path / FOLDER / "snapshots").mkdir(parents=True)
    assert run._models_from_hub("house-1", run.sessions["house-1"], [FOLDER])
    assert run.results["house-1"]["models_verified"]
    assert any("not on the Hub" in line for line in run.results["house-1"]["done"])


def test_hf_source_compares_a_model_the_node_already_shows(monkeypatch, tmp_path):
    """A download cut part-way leaves the folder that the probe takes as the model (#6274)."""
    failed = {"ok": False, "hub_failed": False, "sent": 0, "why": "1 file(s) differ"}
    run = provisioner(monkeypatch, tmp_path, {"house-1": failed})
    (tmp_path / FOLDER / "snapshots").mkdir(parents=True)
    run.results["house-1"]["probe"][f"model:{FOLDER}"] = "1"
    assert not run._step_models("house-1", run.sessions["house-1"])


def test_hf_source_downloads_again_a_shown_model_this_machine_lacks(monkeypatch, tmp_path):
    run = provisioner(monkeypatch, tmp_path, {})
    run.results["house-1"]["probe"][f"model:{FOLDER}"] = "1"
    assert run._step_models("house-1", run.sessions["house-1"])
    assert FakeFetch.downloads == [("house-1", "org/m")]
    assert not run.results["house-1"]["models_verified"]


def test_a_shown_release_snapshot_with_no_source_fails_hf_mode(monkeypatch, tmp_path):
    run = provisioner(monkeypatch, tmp_path, {})
    run.model = "model"
    monkeypatch.setattr(ModelMatrixRegistry, "get_release_source", lambda repo: "release")
    run.results["house-1"]["probe"][f"model:{FOLDER}"] = "1"
    assert not run._step_models("house-1", run.sessions["house-1"])
    assert "not on Hugging Face" in run.results["house-1"]["reason"]
    assert FakeFetch.downloads == []


def test_a_failed_download_is_copied_from_the_neighbour_over_the_lan(monkeypatch, tmp_path):
    (tmp_path / FOLDER / "snapshots").mkdir(parents=True)
    failed = {"ok": False, "hub_failed": True, "sent": 0, "why": "the download failed"}
    run = provisioner(monkeypatch, tmp_path, {"house-2": failed})
    run.results["house-1"]["models_verified"] = True
    assert run._models_from_hub("house-2", run.sessions["house-2"], [FOLDER])
    assert FakeFetch.copies == [
        ("house-2", "house-1", "spark-house-1.local", "owner", "/h/house-1")
    ]


def test_without_a_donor_a_failed_download_fails_the_step_naming_the_command(
    monkeypatch, tmp_path, capsys
):
    (tmp_path / FOLDER / "snapshots").mkdir(parents=True)
    failed = {"ok": False, "hub_failed": True, "sent": 0, "why": "the download failed"}
    run = provisioner(monkeypatch, tmp_path, {"house-1": failed})
    run._fail = lambda host, step, why, left: (capsys.readouterr(), left)[1] and False
    assert not run._models_from_hub("house-1", run.sessions["house-1"], [FOLDER])
    assert FakeFetch.copies == []


def test_rsync_with_a_file_list_sends_only_those_and_keeps_links(tmp_path):
    from dreamference.node.fleet_session import FleetSession

    session = FleetSession("house-1.netbird.selfhosted", "owner", tmp_path)
    seen = []

    def spawn(command, capture, **kwargs):
        seen.append(
            (
                command,
                Path(
                    command[[c.startswith("--files-from=") for c in command].index(True)].split(
                        "=", 1
                    )[1]
                ).read_text(encoding="utf-8"),
            )
        )
        return completed(0)

    session._spawn = spawn
    session._log = lambda *a, **k: None
    assert session.rsync(tmp_path, "/h/x", files=["a/b", "c"]).returncode == 0
    assert seen[0][1] == "a/b\nc\n"
    assert not list(tmp_path.glob("files-*"))


def test_the_lan_copy_leaves_the_donors_own_key_when_its_file_has_no_final_newline(hub, tmp_path):
    # The donor's commands run in a shell whose home is a temporary folder.
    (tmp_path / ".ssh").mkdir()
    keys = tmp_path / ".ssh" / "authorized_keys"
    keys.write_text("ssh-ed25519 AAAAmine owner@laptop", encoding="utf-8")
    recipient, donor = RemoteSession(), RemoteSession()
    donor.host = "house-2"

    def recipient_run(script, input_text=None, timeout=None, **kwargs):
        if lan_answer(script):
            return lan_answer(script)
        if "ssh-keygen" in script:
            token = script.split(" -C ", 1)[1].split()[0]
            return completed(0, f"/tmp/work\nssh-ed25519 AAAAkey {token}\n")
        return completed(0)

    def donor_run(script, input_text=None, timeout=None, **kwargs):
        if lan_answer(script):
            return lan_answer(script)
        if "ssh_host_ed25519" in script:
            return completed(0, "ssh-ed25519 AAAAhost root@x\n")
        env = {"PATH": "/usr/bin:/bin", "HOME": str(tmp_path)}
        return subprocess.run(["/bin/sh", "-c", script], env=env, capture_output=True, text=True)

    recipient.run, donor.run = recipient_run, donor_run
    fetch, _ = fetcher(hub, recipient)
    assert fetch.lan_copy(FOLDER, donor, "spark-1a2b.local", "owner", "/donor/hub")
    assert keys.read_text(encoding="utf-8").splitlines() == ["ssh-ed25519 AAAAmine owner@laptop"]


def test_fleet_hub_fetch_ensure_reports_an_uncached_folder_and_a_failed_copy(hub, monkeypatch):
    """A folder missing here is refused; a failed rsync of the differing files ends the folder."""
    session = RemoteSession(gives={**COMPLETE, "config.json": "0" * 64})
    fetch, _ = fetcher(hub, session)
    missing = fetch.ensure("models--org--none")
    assert missing == {
        "ok": False,
        "hub_failed": False,
        "sent": 0,
        "why": "not in this machine's cache",
    }
    monkeypatch.setattr(fetch, "send", lambda *a, **k: False)
    failed = fetch.ensure(FOLDER)
    assert failed == {"ok": False, "hub_failed": False, "sent": 0, "why": "the copy failed"}


@pytest.mark.skipif(sys.platform == "win32", reason="runs the commands of a POSIX donor")
@pytest.mark.parametrize("tool", ["flock", "perl"])
@pytest.mark.parametrize("change", ["authorise", "remove"])
def test_the_lan_copy_changes_the_donors_keys_only_while_nobody_else_does(
    hub, tmp_path, tool, change
):
    """#1443: a pairing on the donor that read the file before wrote it back without the key."""
    if shutil.which(tool) is None:
        pytest.skip(f"no {tool} here")
    home = Path.home()
    keys = NodeServe.authorized_keys()
    keys.parent.mkdir(mode=0o700, exist_ok=True)
    keys.write_text("ssh-ed25519 AAAAmine owner@laptop\n", encoding="utf-8")
    fetch, _, donor = lan_sessions(hub, home=home)
    assert fetch.lan_copy(FOLDER, donor, "spark-1a2b.local", "owner", "/donor/hub")
    authorise = authorised_lines(donor)[0]
    remove = next(command for command in donor.commands if "sed -i.bak" in command)
    if change == "remove":
        keys.write_text(donor.keys[0], encoding="utf-8")
    before = keys.read_text(encoding="utf-8")
    # A Mac has perl and no `flock` command.
    programs = tmp_path / "programs"
    programs.mkdir()
    for name in ("mkdir", "tail", "date", "sed", "rm", tool):
        (programs / name).symlink_to(shutil.which(name))
    env = {"PATH": str(programs), "HOME": str(home)}
    with NodeServe.keys_lock():
        running = subprocess.Popen(
            ["/bin/sh", "-c", authorise if change == "authorise" else remove], env=env
        )
        with pytest.raises(subprocess.TimeoutExpired):
            running.wait(0.7)
        assert keys.read_text(encoding="utf-8") == before
    assert running.wait(20) == 0
    assert ("ragon-lan-copy-" in keys.read_text(encoding="utf-8")) == (change == "authorise")
    assert "AAAAmine" in keys.read_text(encoding="utf-8")
