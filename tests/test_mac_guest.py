"""scripts/macos/vm/mac-guest: macOS test guests on our own Macs, against stand-ins for lume, ssh, ps and mac-hold.

The stand-ins keep the state a Mac would: a running guest is a file, and `ps` has one Virtualization process for each.
"""

import os
import shutil
import stat
import subprocess
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "macos" / "vm" / "mac-guest"

pytestmark = pytest.mark.skipif(not shutil.which("flock"), reason="the lockf stand-in needs flock")

LUME = """#!/bin/bash
# Every call is logged with the telemetry switch it was given.
echo "telemetry=$LUME_TELEMETRY_ENABLED $*" >> "$FAKE/lume.log"
cmd=$1; name=$2; store=
prev=; for a in "$@"; do [ "$prev" = --storage ] || [ "$prev" = --dest-storage ] && store=$a; prev=$a; done
case $cmd in
  ipsw) echo "https://updates.cdn-apple.com/fake/Restore.ipsw" ;;
  create) [ -z "${FAKE_CREATE_FAILS:-}" ] || exit 1; mkdir -p "$store/$name"; echo disk > "$store/$name/disk.img" ;;
  clone) cp -R "$store/$2" "$store/$3" ;;
  run) [ -z "${FAKE_RUN_FAILS:-}" ] || exit 1
       touch "$FAKE/vz/$name"; trap 'rm -f "$FAKE/vz/$name"; exit 0' TERM
       while [ -e "$FAKE/vz/$name" ]; do sleep 0.05; done ;;
  get) echo '[ { "name" : "'"$name"'", "ipAddress" : "192.168.64.7" } ]' ;;
  stop) rm -f "$FAKE/vz/$name" ;;
  delete) rm -rf "${store:?}/$name" ;;
  setup) n=$(cat "$FAKE/setups" 2>/dev/null || echo 0); echo $((n + 1)) > "$FAKE/setups"
         [ "$n" -ge "${FAKE_SETUP_FAILS:-0}" ] ;;
esac
"""
PS = """#!/bin/bash
case "$*" in *lstart*) echo "Sun Dec 27 12:00:00 2026"; exit ;; esac
for f in "$FAKE"/vz/*; do
  [ -e "$f" ] && echo "/System/XPCServices/com.apple.Virtualization.VirtualMachine.xpc/Contents/MacOS/x"
done
echo /sbin/launchd
# A shell that only names the process is no guest.
echo "zsh -c ps -ax | grep com.apple.Virtualization.VirtualMachine.xpc/Contents/MacOS/"
"""
HOLD = """#!/bin/bash
echo "$*" >> "$FAKE/hold.log"
[ "$1" = hold ] && [ -e "$FAKE/timing" ] && exit 75
[ "$1" = hold ] && echo "$3-id$(wc -l < "$FAKE/hold.log" | tr -d ' ')"
exit 0
"""
# The preset's password works until the golden guest is closed (the script sent over stdin), unless the test says
# that closing it does not help. The script inside is not run.
SSH = """#!/bin/bash
echo "$*" >> "$FAKE/ssh.log"
case "$*" in
  *PreferredAuthentications=password*) [ -e "$FAKE/password-open" ] || [ ! -e "$FAKE/closed" ]; exit ;;
  *"/bin/bash -s") grep -q "PasswordAuthentication no" && touch "$FAKE/closed" ;;
esac
exit 0
"""
LOCKF = """#!/bin/sh
while [ "${1#-}" != "$1" ]; do [ "$1" = -t ] && { wait=$2; shift; }; shift; done
exec flock -o -E 75 -w "$wait" "$@"
"""


class Mac:
    def __init__(self, root: Path) -> None:
        self.root = root
        self.state = root / "state"
        fake, bin_dir = root / "fake", root / "bin"
        (fake / "vz").mkdir(parents=True)
        bin_dir.mkdir()
        tool = self.state / "lume-0.11.7" / "lume"
        tool.parent.mkdir(parents=True)
        named = {
            "ps": PS,
            "mac-hold": HOLD,
            "ssh": SSH,
            "scp": SSH,
            "lockf": LOCKF,
            "uname": "#!/bin/sh\necho Darwin\n",
        }
        for path, text in [(tool, LUME), *((bin_dir / n, t) for n, t in named.items())]:
            path.write_text(text)
            path.chmod(path.stat().st_mode | stat.S_IXUSR)
        self.fake = fake
        (root / "fake.ipsw").write_text("image")
        self.env = {
            "PATH": f"{bin_dir}:{os.environ['PATH']}",
            "HOME": str(root),
            "FAKE": str(fake),
            "MAC_GUEST_DIR": str(self.state),
            "MAC_GUEST_LOCK": str(root / "lock"),
            "MAC_GUEST_HOLD_BIN": str(bin_dir / "mac-hold"),
            "MAC_GUEST_WAIT": "5",
        }

    def __call__(self, *args: str, **env: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [str(SCRIPT), *args],
            env={**self.env, **env},
            capture_output=True,
            text=True,
            timeout=60,
            check=False,
        )

    def golden(self) -> None:
        done = self("create", "--ipsw", str(self.root / "fake.ipsw"))
        assert done.returncode == 0, done.stderr

    def log(self, name: str) -> list[str]:
        path = self.fake / f"{name}.log"
        return path.read_text().splitlines() if path.exists() else []

    def running(self) -> list[str]:
        return sorted(p.name for p in (self.fake / "vz").iterdir())


@pytest.fixture
def mac(tmp_path):
    one = Mac(tmp_path)
    yield one
    for guest in (
        tmp_path / "fake" / "vz"
    ).iterdir():  # the stand-in guests end when their file goes
        guest.unlink()


def test_a_third_guest_is_refused_and_leaves_nothing_behind(mac):
    mac.golden()
    assert mac("start", "one").returncode == 0
    assert mac("start", "two").returncode == 0
    third = mac("start", "three")
    assert third.returncode == 75
    assert "2 guests" in third.stderr
    assert mac.running() == ["one", "two"]
    assert not (mac.state / "vms" / "three").exists()


def test_a_guest_of_another_tool_counts(mac):
    mac.golden()
    (mac.fake / "vz" / "foreign-a").touch()
    (mac.fake / "vz" / "foreign-b").touch()
    assert mac("start", "one").returncode == 75


def test_three_starts_at_once_give_two_guests(mac):
    mac.golden()
    env = {**mac.env}
    starts = [
        subprocess.Popen([str(SCRIPT), "start", n], env=env, stderr=subprocess.DEVNULL)
        for n in ("a", "b", "c")
    ]
    assert sorted(p.wait(timeout=60) for p in starts) == [0, 0, 75]
    assert len(mac.running()) == 2


def test_a_process_list_that_cannot_be_read_starts_nothing(mac):
    mac.golden()
    (mac.root / "bin" / "ps").write_text("#!/bin/sh\nexit 1\n")
    assert mac("start", "one").returncode not in (0, 75)
    assert mac.running() == []


def test_a_timing_hold_refuses_a_guest(mac):
    mac.golden()
    (mac.fake / "timing").touch()
    assert mac("start", "one").returncode == 75
    assert mac.running() == []
    assert not (mac.state / "vms" / "one").exists()


def test_the_hold_lives_as_long_as_the_guest(mac):
    """A hold that ended by the clock would let a speed measurement start beside a living guest."""
    mac.golden()
    before = len(mac.log("hold"))
    assert mac("start", "one").returncode == 0
    pid = (mac.state / "guests" / "one" / "pid").read_text().splitlines()[0]
    first, second, release = mac.log("hold")[before:]
    assert first.startswith("hold shared mac-guest-one ")
    assert f"--pid {pid} " in second
    assert release == f"release mac-guest-one-id{before + 1}"


def test_a_mac_without_mac_hold_is_refused(mac):
    mac.golden()
    assert mac("start", "one", MAC_GUEST_HOLD_BIN="/nonexistent").returncode == 1
    assert mac.running() == []


def test_a_guest_has_no_listener_no_bridge_and_no_shared_folder(mac):
    mac.golden()
    assert mac("start", "one").returncode == 0
    lines = mac.log("lume")
    runs = [line for line in lines if " run " in line]
    assert len(runs) == 2  # the golden guest while it is made, then the clone
    for run in runs:
        for part in ("--vnc disabled", "--display none", "--network nat"):
            assert part in run
        assert "--shared-dir" not in run
        assert "bridged" not in run
    assert all(line.startswith("telemetry=0 ") for line in lines)
    assert not [line for line in lines if " serve" in line or " pull" in line]


def test_ssh_uses_the_guest_key_only(mac):
    mac.golden()
    assert mac("start", "one").returncode == 0
    assert mac("ssh", "one", "true").returncode == 0
    call = mac.log("ssh")[-1]
    for part in (
        "-F /dev/null",
        "IdentitiesOnly=yes",
        "ForwardAgent=no",
        "StrictHostKeyChecking=yes",
    ):
        assert part in call
    assert str(mac.state / "ssh" / "id") in call
    assert not (mac.root / ".ssh").exists()


def test_a_golden_guest_that_takes_a_password_is_thrown_away(mac):
    (mac.fake / "password-open").touch()
    done = mac("create", "--ipsw", str(mac.root / "fake.ipsw"))
    assert done.returncode == 1
    assert "password" in done.stderr
    assert not (mac.state / "vms" / "golden").exists()
    assert mac.running() == []


def test_a_failed_create_leaves_no_golden_guest(mac):
    done = mac("create", "--ipsw", str(mac.root / "fake.ipsw"), FAKE_CREATE_FAILS="1")
    assert done.returncode == 1
    assert mac("start", "one").returncode == 1


def test_a_set_up_that_fails_twice_is_tried_again(mac):
    done = mac("create", "--ipsw", str(mac.root / "fake.ipsw"), FAKE_SETUP_FAILS="2")
    assert done.returncode == 0, done.stderr
    assert (mac.fake / "setups").read_text() == "3\n"


def test_a_set_up_that_keeps_failing_leaves_no_golden_guest(mac):
    assert (
        mac("create", "--ipsw", str(mac.root / "fake.ipsw"), FAKE_SETUP_FAILS="9").returncode == 1
    )
    assert not (mac.state / "vms" / "golden").exists()


def test_create_refuses_beside_a_running_guest(mac):
    (mac.fake / "vz" / "foreign").touch()
    assert mac("create", "--ipsw", str(mac.root / "fake.ipsw")).returncode == 75


def test_a_guest_that_does_not_start_is_reported_and_gives_its_hold_back(mac):
    mac.golden()
    assert mac("start", "one", FAKE_RUN_FAILS="1").returncode == 1
    assert mac.log("hold")[-1] == "release mac-guest-one"
    assert not (mac.state / "vms" / "one").exists()


def test_stop_keeps_the_disk_and_wipe_removes_it(mac):
    mac.golden()
    mac("start", "one")
    assert mac("stop", "one").returncode == 0
    assert mac.running() == []
    assert (mac.state / "vms" / "one" / "disk.img").exists()
    assert mac("start", "one").returncode == 0
    assert mac("wipe", "one").returncode == 0
    assert mac.running() == []
    assert not (mac.state / "vms" / "one").exists()
    assert not (mac.state / "guests" / "one").exists()
    assert (mac.state / "vms" / "golden").exists()


def test_wipe_and_stop_touch_only_guests_this_tool_made(mac):
    mac.golden()
    (mac.fake / "vz" / "foreign").touch()
    for command in ("stop", "wipe"):
        assert mac(command, "foreign").returncode == 1
    assert mac.running() == ["foreign"]


def test_the_golden_guest_is_never_started_as_a_run(mac):
    mac.golden()
    assert mac("start", "golden").returncode == 2


@pytest.mark.parametrize("name", ["../x", "a/b", "", "-x", "a b"])
def test_names_that_could_leave_the_folder_are_refused(mac, name):
    mac.golden()
    assert mac("start", name).returncode == 2


def test_list_names_each_guest_and_its_state(mac):
    mac.golden()
    mac("start", "one")
    mac("start", "two")
    mac("stop", "two")
    out = mac("list").stdout
    assert "golden stopped" in out
    assert "one running" in out
    assert "two stopped" in out
    assert "running on this Mac: 1 of 2" in out
