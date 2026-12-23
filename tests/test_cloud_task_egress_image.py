"""The task image and the egress rule (remote sessions RS4 follow-up, RS-1, T12), on stand-ins.

Nothing here is run as root and no command reaches the machine: the namespace code takes a `Run`
seam, and a stand-in kernel keeps what the commands "applied" so the read-back can be checked.
"""

import json
import multiprocessing
import re
import sys
from pathlib import Path

import pytest

from dreamference.remote import cloud_task_image as image
from dreamference.remote.cloud_task_egress import (
    FORWARD_FILE,
    SLOT_TRIES,
    SLOTS,
    TaskEgress,
    ipv6_file,
    subprocess_runner,
)
from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_rules import IMAGE
from dreamference.remote.cloud_task_sandbox import Sandbox

PRIMARY, PORT = "10.20.30.40", 8000


class Kernel:
    """Records every command, keeps the rules a command applied, and can fail one on demand."""

    def __init__(self, fail_on=None, forward="1", hide_rules=False, ipv6_off="1"):
        self.log: list[list[str]] = []
        self.inside: dict[str, str] = {}
        self.host: dict[str, str] = {}
        self.fail_on = fail_on
        self.forward = forward
        self.ipv6_off = ipv6_off
        self.hide_rules = hide_rules
        self.existing: set[str] = (
            set()
        )  # resources another job owns: "netns:x", "link:x", "table:x"
        self.owned: set[str] = set()  # what our commands created
        self.deleted: list[str] = []
        self.handles: dict[str, int] = {}
        self.next_handle = 1
        self.stuck: set[str] = set()  # commands that fail (removal errors)

    def resources(self, argv):
        """Claims (create fails on an existing resource) and releases; None for other commands."""
        key = " ".join(argv[:3])
        names = {"nft create table": "table", "ip netns add": "netns", "ip link add": "link"}
        if key in names:
            claim = f"{names[key]}:{argv[-1] if key != 'ip link add' else argv[3]}"
            claim = claim.replace("table:ip", "table:" + argv[-1])
            if claim in self.existing | self.owned:
                return 1, "exists"
            if key == "nft create table":
                self.handles[claim] = self.next_handle
                self.next_handle += 1
            self.owned.add(claim)
            return 0, ""
        gone = {"nft delete table": "table", "ip netns delete": "netns", "ip link delete": "link"}
        if key in gone:
            item = f"{gone[key]}:{argv[-1]}"
            if key == "nft delete table" and argv[4] == "handle":
                by_handle = {str(v): k for k, v in self.handles.items()}
                if argv[5] not in by_handle:
                    return 1, ""
                item = by_handle[argv[5]]
            self.handles.pop(item, None)
            self.deleted.append(item)
            self.owned.discard(item)
        return None

    def __call__(self, argv, stdin=""):
        self.log.append(argv)
        if " ".join(argv) in self.stuck or (
            self.fail_on
            and self.fail_on in " ".join(argv)
            and argv[:3] != ["nft", "delete", "table"]
        ):
            return 1, ""
        verdict = self.resources(argv)
        if verdict is not None:
            return verdict
        if argv[:3] == ["ip", "netns", "exec"] and argv[4:7] == ["nft", "-f", "-"]:
            self.inside[argv[3]] = stdin
        elif argv[:3] == ["nft", "-f", "-"]:
            slot = re.search(r"table ip ragon_task_(\d+)", stdin).group(1)
            self.host[slot] = stdin
        elif argv[-2:] == ["list", "ruleset"]:
            return 0, "" if self.hide_rules else self.inside.get(argv[3], "")
        elif argv[-4:-1] == ["list", "table", "ip"]:
            return 0, "" if self.hide_rules else self.host.get(argv[-1].rsplit("_", 1)[1], "")
        elif argv[0] == "cat":  # the forwarding switch, or the veth's IPv6 switch
            return 0, (self.forward if argv == ["cat", FORWARD_FILE] else self.ipv6_off) + "\n"
        elif argv[:3] == ["ip", "netns", "delete"]:
            self.inside.pop(argv[3], None)
        return self.probe(argv)

    def probe(self, argv):
        """The read-backs of what still exists (veth, namespaces)."""
        alive = self.owned | self.existing
        if argv == ["nft", "-j", "-a", "list", "tables"]:
            tables = [
                {"table": {"family": "ip", "name": k[6:], "handle": v}}
                for k, v in self.handles.items()
            ]
            return 0, json.dumps({"nftables": tables})
        if argv == ["ip", "-j", "link", "show"]:
            return 0, json.dumps([{"ifname": k[5:]} for k in alive if k.startswith("link:")])
        if argv == ["ip", "-j", "netns", "list"]:
            return 0, json.dumps([{"name": k[6:]} for k in alive if k.startswith("netns:")])
        if argv[:4] == ["ip", "link", "show", "dev"]:
            return (0, "") if f"link:{argv[4]}" in alive else (1, "")
        if argv == ["ip", "netns", "list"]:
            return 0, "".join(f"{x[6:]}\n" for x in alive if x.startswith("netns:"))
        return 0, ""


def egress(kernel=None, primary=PRIMARY, port=PORT, tries=SLOT_TRIES):
    kernel = kernel or Kernel()
    return TaskEgress(primary, port, kernel, tries), kernel


# -- the rules say one destination ------------------------------------------------------------------


@pytest.mark.parametrize(
    ("primary", "port"),
    [
        ("::1", 8000),
        ("fd00::5", 8000),
        ("127.0.0.1", 8000),
        ("0.0.0.0", 8000),
        ("224.0.0.1", 8000),
        ("169.254.1.1", 8000),
        ("primary.example", 8000),
        ("10.0.0.0/8", 8000),
        ("", 8000),
        (PRIMARY, 0),
        (PRIMARY, 65536),
        (PRIMARY, True),
        (None, 8000),
    ],
)
def test_the_primary_must_be_one_routable_ipv4_address_and_a_real_port(primary, port):
    with pytest.raises(ValueError):
        TaskEgress(primary, port, Kernel())


def test_the_rules_allow_loopback_replies_and_the_primary_and_nothing_else():
    rules = egress()[0].inside_rules()
    accepts = [line.strip() for line in rules.splitlines() if line.strip().endswith("accept")]
    assert accepts == [
        'iif "lo" accept',
        "ct state established,related accept",
        'oif "lo" accept',
        "ct state established,related accept",
        f"ip daddr {PRIMARY} tcp dport {PORT} accept",
    ]
    assert rules.count("policy drop") == 3 and "policy accept" not in rules
    assert len(re.findall(r"daddr", rules)) == 1


def test_the_host_rules_send_the_tasks_veth_to_the_primary_or_drop():
    node, _ = egress()
    rules = node.host_rules(7)
    assert f'iifname "rth7" ip daddr {PRIMARY} tcp dport {PORT} accept\n' in rules
    assert rules.index('iifname "rth7" ip daddr') < rules.index('iifname "rth7" drop')
    assert 'oifname "rth7" drop' in rules
    assert f"ip saddr {node.addresses(7)[0]} ip daddr {PRIMARY} masquerade" in rules


def test_slots_give_distinct_private_networks_and_short_device_names():
    node, _ = egress()
    nets = {node.addresses(n)[0] for n in range(SLOTS)}
    assert len(nets) == SLOTS and all(n.startswith("10.200.") and n.endswith("/30") for n in nets)
    assert node.addresses(0) == ("10.200.0.0/30", "10.200.0.1", "10.200.0.2")
    assert node.addresses(65) == ("10.200.1.4/30", "10.200.1.5", "10.200.1.6")
    assert all(len(d) <= 15 for n in (0, SLOTS - 1) for d in node.devices(n))


# -- making and removing ----------------------------------------------------------------------------


def test_a_made_namespace_has_both_layers_and_is_proved_by_reading_them_back():
    node, kernel = egress()
    assert node.make("ragon-task-a") and node.make("ragon-task-b")
    assert node.slots == {"ragon-task-a": 0, "ragon-task-b": 1}
    assert kernel.log[0] == ["nft", "create", "table", "ip", "ragon_task_0"]
    assert kernel.log[1] == ["ip", "netns", "add", "ragon-task-a"]
    assert PRIMARY in kernel.inside["ragon-task-a"] and "ragon_task_1" in kernel.host["1"]
    # The rules go in before the read-back, and the namespace rules before the host's forward rule.
    flat = [" ".join(c) for c in kernel.log[:15]]
    assert flat.index("ip netns exec ragon-task-a nft -f -") < flat.index("nft -f -")
    assert flat.index("nft -f -") < flat.index(
        "ip netns exec ragon-task-a nft --numeric-priority list ruleset"
    )


def test_every_failing_command_removes_only_what_it_made():
    node, _ = egress()
    steps = [argv for argv, _ in node.setup_commands("ragon-task-x", 0)]
    for index, step in enumerate(steps):
        node, kernel = egress(Kernel(fail_on=" ".join(step)), tries=1)
        assert node.make("ragon-task-x") is False
        assert node.slots == {}
        assert kernel.owned == set()  # everything this call created is gone again
        undone = {
            1: ["table:ragon_task_0"],
            2: ["table:ragon_task_0", "netns:ragon-task-x"],
        }
        want = undone.get(index, ["table:ragon_task_0", "netns:ragon-task-x", "link:rth0"])
        if index == 0:
            want = []
        assert sorted(kernel.deleted) == sorted(want), step


@pytest.mark.parametrize("taken", ["table:ragon_task_0", "netns:ragon-task-x", "link:rth0"])
def test_a_resource_that_already_exists_survives_a_failed_make(taken):
    kernel = Kernel()
    kernel.existing.add(taken)
    node, _ = egress(kernel, tries=1)
    assert node.make("ragon-task-x") is False and node.slots == {}
    assert taken not in kernel.deleted
    assert kernel.owned == set()


def test_the_second_worker_on_the_same_slot_is_refused_and_leaves_the_first_alone():
    kernel = Kernel()
    first, _ = egress(kernel)
    second, _ = egress(kernel, tries=1)
    assert first.make("ragon-task-a")
    assert second.make("ragon-task-b") is False  # same slot 0: the table claim collides
    assert {"table:ragon_task_0", "netns:ragon-task-a", "link:rth0"} <= kernel.owned
    assert "ragon_task_0" in kernel.host["0"] and "ragon-task-a" in kernel.inside


def test_a_taken_or_stale_table_moves_the_task_to_the_next_slot_and_is_left_alone():
    kernel = Kernel()
    kernel.existing |= {"table:ragon_task_0", "table:ragon_task_1"}  # a dead worker's leftovers
    node, _ = egress(kernel)
    assert node.make("ragon-task-x") and node.slots == {"ragon-task-x": 2}
    assert not kernel.deleted and "ragon_task_2" in kernel.host["2"]
    second, _ = egress(kernel)  # another worker process: slot 2 is held by its table now
    assert second.make("ragon-task-y") and second.slots == {"ragon-task-y": 3}


def test_slot_probing_is_bounded_and_a_later_failure_does_not_probe_on():
    kernel = Kernel()
    kernel.existing |= {f"table:ragon_task_{n}" for n in range(SLOT_TRIES)}
    node, _ = egress(kernel)
    assert node.make("ragon-task-x") is False and node.slots == {}
    creates = [c for c in kernel.log if c[:3] == ["nft", "create", "table"]]
    assert len(creates) == SLOT_TRIES and not kernel.deleted
    node, kernel = egress(Kernel(fail_on="ip netns add"))
    assert node.make("ragon-task-x") is False
    assert [c for c in kernel.log if c[:3] == ["nft", "create", "table"]] == [
        ["nft", "create", "table", "ip", "ragon_task_0"]
    ]


def test_the_host_side_of_the_veth_has_ipv6_off_before_it_comes_up_and_is_read_back():
    node, kernel = egress()
    assert node.make("ragon-task-a")
    flat = [" ".join(c) for c in kernel.log]
    off = flat.index("sysctl -q -w net.ipv6.conf.rth0.disable_ipv6=1")
    assert off < flat.index("ip link set rth0 up")
    assert f"cat {ipv6_file('rth0')}" in flat
    node, kernel = egress(Kernel(ipv6_off="0"))
    assert node.make("ragon-task-a") is False and node.slots == {}
    assert ["ip", "netns", "delete", "ragon-task-a"] in kernel.log


@pytest.mark.parametrize("what", ["rules_missing", "no_forwarding"])
def test_a_namespace_whose_rules_cannot_be_read_back_is_refused_and_removed(what):
    kernel = Kernel(
        hide_rules=what == "rules_missing", forward="0" if what == "no_forwarding" else "1"
    )
    node, _ = egress(kernel)
    assert node.make("ragon-task-a") is False
    assert node.slots == {} and ["ip", "netns", "delete", "ragon-task-a"] in kernel.log


def _tamper(edit_inside=None, edit_host=None):
    kernel = Kernel()
    node, _ = egress(kernel)
    original = kernel.__call__

    def run(argv, stdin=""):
        if argv[:3] == ["ip", "netns", "exec"] and argv[4:7] == ["nft", "-f", "-"] and edit_inside:
            stdin = edit_inside(stdin)
        if argv[:3] == ["nft", "-f", "-"] and edit_host:
            stdin = edit_host(stdin)
        return original(argv, stdin)

    node.run = run
    return node, kernel


INSIDE_ALLOW = f"    ip daddr {PRIMARY} tcp dport {PORT} accept\n"
HOST_DROP = '    iifname "rth0" drop\n'


@pytest.mark.parametrize(
    "edit",
    [
        lambda t: t.replace("policy drop", "policy accept"),
        lambda t: t.replace(INSIDE_ALLOW, ""),
        lambda t: t.replace(INSIDE_ALLOW, INSIDE_ALLOW + "    ip daddr 192.0.2.8 accept\n"),
        lambda t: t.replace(INSIDE_ALLOW, "    ip daddr 192.0.2.8 accept\n" + INSIDE_ALLOW),
        lambda t: t.replace(
            '    oif "lo" accept\n', '    oif "lo" accept\n    ip daddr 0.0.0.0/0 accept\n'
        ),
        lambda t: t + "table ip extra { chain c { accept } }\n",
        lambda t: t.replace("{", "{{", 1),
    ],
)
def test_the_inside_ruleset_must_be_exactly_the_expected_one(edit):
    node, _ = _tamper(edit_inside=edit)
    assert node.make("ragon-task-a") is False and node.slots == {}


@pytest.mark.parametrize(
    "edit",
    [
        lambda t: t.replace(HOST_DROP, ""),  # a missing host drop
        lambda t: t.replace(HOST_DROP, HOST_DROP + '    iifname "rth0" accept\n'),  # an extra allow
        lambda t: t.replace(HOST_DROP, '    iifname "rth0" accept\n' + HOST_DROP),
        lambda t: t.replace(
            f'    iifname "rth0" ip daddr {PRIMARY}', f'    iifname "rth0" ip daddr {PRIMARY} '
        ).replace("masquerade", "masquerade\n    accept"),
        lambda t: t.replace("policy accept", "policy drop", 1),
        lambda t: t.replace("priority -10", "priority 10"),
    ],
)
def test_the_host_ruleset_must_be_exactly_the_expected_one(edit):
    node, _ = _tamper(edit_host=edit)
    assert node.make("ragon-task-a") is False and node.slots == {}


def test_a_reformatted_but_identical_ruleset_is_accepted():
    # `nft list` prints names and layout its own way; the same rules in the same order pass.
    node, _ = _tamper(
        edit_inside=lambda t: (
            t.replace("priority 0", "priority filter")
            .replace("; ", ";\n\t\t")
            .replace("\n  ", "\n\t")
        )
    )
    assert node.make("ragon-task-a") is True


@pytest.mark.parametrize(
    "name",
    [
        "",
        "task",
        "ragon-task-",
        "ragon-task-a b",
        "ragon-task-a\n",
        "ragon-task-a;rm",
        "ragon-task-../x",
        None,
        7,
    ],
)
def test_a_name_outside_the_task_pattern_runs_nothing(name):
    node, kernel = egress()
    assert node.make(name) is False and kernel.log == []


def test_a_name_in_use_and_a_full_table_are_refused():
    node, kernel = egress()
    assert node.make("ragon-task-a")
    count = len(kernel.log)
    assert node.make("ragon-task-a") is False and len(kernel.log) == count
    node.slots = {f"ragon-task-{n}": n for n in range(SLOTS)}
    assert node.make("ragon-task-new") is False


def test_drop_removes_the_rules_and_frees_the_slot_and_is_safe_twice():
    node, kernel = egress()
    node.make("ragon-task-a")
    node.drop("ragon-task-a")
    node.drop("ragon-task-a")
    assert node.slots == {}
    assert kernel.deleted.count("table:ragon_task_0") == 1
    assert node.make("ragon-task-b") and node.slots == {"ragon-task-b": 0}  # the slot is reused


def test_a_crashing_runner_is_a_refusal_not_an_exception():
    def boom(argv, stdin=""):
        raise OSError("no")

    node = TaskEgress(PRIMARY, PORT, boom)
    assert node.make("ragon-task-a") is False and node.slots == {}


def test_isolation_and_the_container_use_the_namespace_this_code_made(tmp_path):
    node, kernel = egress()
    isolation = Isolation(str(tmp_path / "jobs"), node.make, node.drop)
    one, two = isolation.create("task_1"), isolation.create("task_2")
    assert one and two and one.netns != two.netns and node.slots == {one.netns: 0, two.netns: 1}
    argv = Sandbox("linux").wrap(one, ["true"])
    assert f"--network=ns:/run/netns/{one.netns}" in argv
    isolation.release(one)
    assert node.slots == {two.netns: 1}
    assert ["ip", "netns", "delete", one.netns] in kernel.log


def test_a_namespace_that_fails_gives_no_space_and_no_folder(tmp_path):
    node, _ = egress(Kernel(hide_rules=True))
    isolation = Isolation(str(tmp_path / "jobs"), node.make, node.drop)
    assert isolation.create("task_1") is None
    assert not list((tmp_path / "jobs").iterdir())


@pytest.mark.skipif(sys.platform == "win32", reason="runs the POSIX programs true and false")
def test_the_real_runner_is_without_a_shell_and_a_missing_program_is_127():
    assert subprocess_runner(["true"], "")[0] == 0
    assert subprocess_runner(["false"], "")[0] == 1
    assert subprocess_runner(["ragon-no-such-program"], "")[0] == 127
    assert subprocess_runner(["echo", "a; echo b"], "")[1] == "a; echo b\n"


# -- the image --------------------------------------------------------------------------------------


def text():
    return image.CONTAINERFILE.read_text()


def test_the_shipped_containerfile_is_sound_and_its_tag_is_the_one_the_sandbox_runs():
    assert image.CONTAINERFILE.is_file() and image.check(text()) == []
    assert IMAGE == "ragon-task-base"
    assert "task_image/*" in (Path(__file__).parents[1] / "setup.py").read_text()


@pytest.mark.parametrize(
    ("old", "new", "word"),
    [
        ("USER 10001:10001", "USER root", "unprivileged"),
        ("USER 10001:10001", "USER 0", "unprivileged"),
        ("USER 10001:10001", "", "unprivileged"),
        ("debian:12-slim", "debian:latest", "fixed tag"),
        ("debian:12-slim", "debian", "fixed tag"),
        (
            "COPY ragon /usr/local/bin/ragon",
            "ADD https://x.invalid/ragon /usr/local/bin/ragon",
            "ADD",
        ),
        ("ENV HOME=/task", "ENV HOME=/task API_TOKEN=abc", "secret"),
        ("ENV HOME=/task", "ENV HOME=/root", "HOME"),
        ("COPY ragon /usr/local/bin/ragon", "COPY . /app", "ragon binary"),
    ],
)
def test_a_containerfile_that_breaks_a_rule_is_flagged(old, new, word):
    assert old in text()
    problems = image.check(text().replace(old, new))
    assert any(word in p for p in problems), problems


def test_a_release_build_needs_the_base_by_digest():
    digest = "docker.io/library/debian@sha256:" + "a" * 64
    assert any("digest" in p for p in image.check(text(), release=True))
    assert (
        image.check(text().replace("docker.io/library/debian:12-slim", digest), release=True) == []
    )


def test_the_build_command_is_one_argv_for_the_image_with_no_shell():
    command = image.build_command("/build/ctx")
    assert command[:2] == ["podman", "build"] and command[-2:] == ["--", "/build/ctx"]
    assert command[command.index("--tag") + 1] == IMAGE and "--no-cache" in command
    assert command[command.index("--file") + 1] == str(image.CONTAINERFILE)
    digest = "docker.io/library/debian@sha256:" + "b" * 64
    assert ["--build-arg", f"BASE={digest}"] == image.build_command("/c", digest)[-4:-2]


@pytest.mark.parametrize(
    ("context", "base"), [("", None), ("-v", None), ("/c", "x y"), ("/c", "--x"), ("/c", "a;b")]
)
def test_a_bad_build_folder_or_base_is_refused(context, base):
    with pytest.raises(ValueError):
        image.build_command(context, base)


# -- red-team fixes (D7 D11 D12) --------------------------------------------------------------------


def test_a_name_with_a_trailing_newline_runs_nothing():
    from dreamference.remote.cloud_task_egress import NAME_RE

    node, kernel = egress()
    assert NAME_RE.fullmatch("ragon-task-abc\n") is None
    assert node.make("ragon-task-abc\n") is False
    assert kernel.log == []


@pytest.mark.parametrize("primary", ["10.200.0.1", "10.200.255.254", "10.200.1.5"])
def test_the_primary_may_not_sit_in_the_tasks_own_range(primary):
    with pytest.raises(ValueError):
        TaskEgress(primary, 443)


def test_the_host_rules_filter_the_veth_on_input_too():
    node, _ = egress()
    rules = node.host_rules(7)
    assert "hook input" in rules
    assert rules.index('iifname "rth7" ip daddr') < rules.index("chain forward")
    head = rules[: rules.index("chain forward")]
    assert 'iifname "rth7" drop' in head


def test_a_host_table_without_the_input_chain_fails_the_read_back():
    node, _ = egress()
    original = node.host_rules
    node.host_rules = lambda slot: original(slot).replace("hook input", "hook prerouting")
    assert node.make("ragon-task-a") is False
    assert "ragon-task-a" not in node.slots


def _without_input_drop(rules: str) -> str:
    """The host rules with the hook kept but the veth drop removed from the input chain only."""
    head, _, tail = rules.partition("chain forward")
    return head.replace('    iifname "rth0" drop\n', "") + "chain forward" + tail


def test_an_input_hook_without_its_veth_drop_fails_the_read_back_even_if_forward_has_one():
    node, _ = egress()
    original = node.host_rules
    node.host_rules = lambda slot: _without_input_drop(original(slot))
    assert 'iifname "rth0" drop' in node.host_rules(0)  # the forward chain still has its drop
    assert "hook input" in node.host_rules(0)
    assert node.make("ragon-task-a") is False
    assert "ragon-task-a" not in node.slots


def test_an_input_chain_with_the_drop_before_the_allow_fails_the_read_back():
    node, _ = egress()
    original = node.host_rules
    allow = f'    iifname "rth0" ip daddr {PRIMARY} tcp dport {PORT} accept\n'
    drop = '    iifname "rth0" drop\n'

    def swapped(slot):
        return original(slot).replace(allow + drop, drop + allow, 1)

    node.host_rules = swapped
    assert node.make("ragon-task-a") is False


def test_an_input_chain_missing_its_allow_for_the_primary_fails_the_read_back():
    node, _ = egress()
    original = node.host_rules
    allow = f'    iifname "rth0" ip daddr {PRIMARY} tcp dport {PORT} accept\n'
    node.host_rules = lambda slot: original(slot).replace(allow, "", 1)
    assert node.make("ragon-task-a") is False


@pytest.mark.parametrize(
    "extra",
    [
        '    iifname "rth0" accept\n',
        "    accept\n",
        '    iifname "rth0" tcp dport 22 accept\n',
        "    jump other\n",
        "    return\n",
    ],
)
def test_an_earlier_terminal_verdict_in_the_input_chain_fails_the_read_back(extra):
    node, _ = egress()
    original = node.host_rules
    allow = f'    iifname "rth0" ip daddr {PRIMARY} tcp dport {PORT} accept\n'
    node.host_rules = lambda slot: original(slot).replace(allow, extra + allow, 1)
    assert extra in node.host_rules(0)
    assert node.make("ragon-task-a") is False
    assert "ragon-task-a" not in node.slots


def test_a_trailing_extra_rule_after_the_drop_fails_the_read_back():
    node, _ = egress()
    original = node.host_rules
    drop = '    iifname "rth0" drop\n'
    node.host_rules = lambda slot: original(slot).replace(drop, drop + "    counter\n", 1)
    assert node.make("ragon-task-a") is False


@pytest.mark.parametrize("flag", ["flags dormant", "flags dormant,owner"])
def test_a_dormant_host_table_fails_the_read_back(flag):
    node, _ = egress()
    original = node.host_rules
    node.host_rules = lambda slot: original(slot).replace(
        " {\n  chain input", f" {{\n  {flag}\n  chain input", 1
    )
    assert "dormant" in node.host_rules(0)
    assert node.make("ragon-task-a") is False
    assert "ragon-task-a" not in node.slots


def test_a_host_table_with_another_name_fails_the_read_back():
    kernel = Kernel()
    node = TaskEgress(PRIMARY, PORT, lambda argv, stdin="": _renamed(kernel, argv, stdin))
    assert node.make("ragon-task-a") is False


def _renamed(kernel, argv, stdin):
    code, out = kernel(argv, stdin)
    if argv[-4:-1] == ["list", "table", "ip"]:
        out = out.replace("table ip ragon_task_", "table ip other_task_", 1)
    return code, out


def test_the_exact_input_chain_passes_the_read_back():
    node, _ = egress()
    assert node.make("ragon-task-a") is True


@pytest.mark.parametrize(
    ("layer", "expected", "changed"),
    [
        ("host", "table ip ragon_task_0", "table ip ragon_task_01"),
        ("host", "table ip ragon_task_0", "table ip ragon_task_0_extra"),
        ("host", "chain input {", "chain input_other {"),
        ("host", "priority -10; policy accept", "priority 0; policy accept"),
        ("host", "chain forward {", "chain unused {"),
        ("host", 'oifname "rth0" drop', 'oifname "rth1" drop'),
        ("host", "masquerade", "counter"),
        ("inside", "table inet ragon_task", "table inet ragon_task_extra"),
        ("inside", "chain output {", "chain unused {"),
        ("inside", 'oif "lo" accept', 'oif "lo " accept'),
    ],
)
def test_unexpected_table_readback_refuses_and_removes_namespace(layer, expected, changed):
    node, kernel = egress()

    def readback(argv, stdin=""):
        code, output = kernel(argv, stdin)
        if "list" in argv and "-j" not in argv and ("ruleset" in argv) == (layer == "inside"):
            assert expected in output
            output = output.replace(expected, changed, 1)
        return code, output

    node.run = readback
    assert not node.make("ragon-task-a")
    assert node.slots == {}
    assert ["ip", "netns", "delete", "ragon-task-a"] in kernel.log


@pytest.mark.parametrize(("table", "accepted"), [("ragon_task_1", True), ("ragon_task_10", False)])
def test_second_task_requires_its_own_listed_table(table, accepted):
    node, kernel = egress()
    assert node.make("ragon-task-first")
    host, _ = node.devices(1)
    # Independent numeric-priority listing for the second slot, with nft-style indentation.
    listing = f"""table ip {table} {{
\tchain input {{
\t\ttype filter hook input priority -10; policy accept;
\t\tiifname "{host}" ip daddr {PRIMARY} tcp dport {PORT} accept
\t\tiifname "{host}" drop
\t}}

\tchain forward {{
\t\ttype filter hook forward priority -10; policy accept;
\t\tiifname "{host}" ip daddr {PRIMARY} tcp dport {PORT} accept
\t\tiifname "{host}" drop
\t\toifname "{host}" ct state established,related accept
\t\toifname "{host}" drop
\t}}

\tchain postrouting {{
\t\ttype nat hook postrouting priority 100; policy accept;
\t\tip saddr {node.addresses(1)[0]} ip daddr {PRIMARY} masquerade
\t}}
}}
"""

    def readback(argv, stdin=""):
        result = kernel(argv, stdin)
        if argv[-4:] == ["list", "table", "ip", "ragon_task_1"]:
            return 0, listing
        return result

    node.run = readback
    assert node.make("ragon-task-second") is accepted
    assert node.slots == (
        {"ragon-task-first": 0, "ragon-task-second": 1} if accepted else {"ragon-task-first": 0}
    )
    # The reservation removes only what this make created (by handle); the first task's table stays.
    assert ("table:ragon_task_1" in kernel.deleted) is (not accepted)
    assert "table:ragon_task_0" not in kernel.deleted


# -- the slot stays reserved until the cleanup is confirmed (cross-family review of PR 376) -----------


def test_the_table_reservation_outlives_the_link_and_namespace_removal():
    node, kernel = egress()
    assert node.make("ragon-task-a")
    kernel.log.clear()
    node.drop("ragon-task-a")
    deletes = [" ".join(c) for c in kernel.log if "delete" in c]
    assert deletes == [
        "ip link delete rth0",
        "ip netns delete ragon-task-a",
        "nft delete table ip handle 1",
    ]
    assert node.slots == {}


def test_an_overlapping_worker_cannot_take_the_slot_while_the_first_is_dropping():
    kernel = Kernel()
    first, _ = egress(kernel)
    second, _ = egress(kernel, tries=1)
    assert first.make("ragon-task-a")
    seen = {}
    original = kernel.__call__

    def run(argv, stdin=""):
        if argv[:3] == ["ip", "netns", "delete"]:  # mid-cleanup: the second worker tries
            assert "table:ragon_task_0" in kernel.owned
            start = len(kernel.log)
            seen["second"] = second.make("ragon-task-b")
            assert kernel.log[start:] == [["nft", "create", "table", "ip", "ragon_task_0"]]
        return original(argv, stdin)

    first.run = run
    first.drop("ragon-task-a")
    assert seen["second"] is False and second.slots == {}
    assert second.make("ragon-task-b") is True  # free again once the first finished


def test_a_failed_removal_keeps_ownership_and_the_reservation_then_retries():
    kernel = Kernel()
    node, _ = egress(kernel)
    other, _ = egress(kernel, tries=1)
    assert node.make("ragon-task-a")
    kernel.stuck.add("ip netns delete ragon-task-a")
    node.drop("ragon-task-a")
    assert node.slots == {"ragon-task-a": 0}
    assert "table:ragon_task_0" in kernel.owned and "netns:ragon-task-a" in kernel.owned
    assert "table:ragon_task_0" not in kernel.deleted
    assert other.make("ragon-task-b") is False  # the slot is still taken
    kernel.stuck.clear()
    node.drop("ragon-task-a")
    assert node.slots == {} and kernel.owned == set()
    assert other.make("ragon-task-b") is True


def test_a_removal_that_raises_keeps_ownership():
    kernel = Kernel()
    node, _ = egress(kernel)
    assert node.make("ragon-task-a")
    original = kernel.__call__

    def run(argv, stdin=""):
        if argv[:3] == ["ip", "link", "delete"]:
            raise OSError("busy")
        return original(argv, stdin)

    node.run = run
    node.drop("ragon-task-a")
    assert node.slots == {"ragon-task-a": 0} and "table:ragon_task_0" in kernel.owned


@pytest.mark.parametrize(
    ("resource", "delete", "inventory"),
    [
        ("link:rth0", "ip link delete rth0", ["ip", "-j", "link", "show"]),
        ("netns:ragon-task-a", "ip netns delete ragon-task-a", ["ip", "-j", "netns", "list"]),
    ],
)
@pytest.mark.parametrize(
    ("rc", "output"),
    [(1, "[]"), (0, "truncated"), (0, "[{}]"), (0, " " * 262145 + "[]")],
    ids=["failed", "incomplete", "unknown-record", "oversized"],
)
def test_failed_removal_requires_a_complete_inventory(resource, delete, inventory, rc, output):
    node, kernel = egress()
    assert node.make("ragon-task-a")
    kernel.stuck.add(delete)

    def unreadable(argv, stdin=""):
        if (
            argv == inventory
            or argv[:4] == ["ip", "link", "show", "dev"]
            or argv == ["ip", "netns", "list"]
        ):
            return rc, output
        return kernel(argv, stdin)

    node.run = unreadable
    node.drop("ragon-task-a")
    assert resource in kernel.owned and "table:ragon_task_0" in kernel.owned
    assert node.slots == {"ragon-task-a": 0}
    assert not egress(kernel, tries=1)[0].make("ragon-task-b")
    kernel.stuck.clear()
    node.run = kernel
    node.drop("ragon-task-a")
    assert not node.slots and not kernel.owned


@pytest.mark.parametrize(
    ("failure", "stuck"),
    [
        ("ip netns add", "nft delete table ip handle 1"),
        ("ip link add", "ip netns delete ragon-task-a"),
        ("ip addr add", "ip link delete rth0"),
        ("nft --numeric-priority list ruleset", "ip link delete rth0"),
    ],
)
def test_failed_setup_keeps_only_the_acquired_resources_until_retry(failure, stuck):
    kernel = Kernel(fail_on=failure)
    node, _ = egress(kernel)
    if failure == "ip netns add":
        kernel.existing.add("netns:ragon-task-a")
    if failure == "ip link add":
        kernel.existing.add("link:rth0")
    kernel.stuck.update(
        {stuck, "nft delete table ip ragon_task_0"} if failure == "ip netns add" else {stuck}
    )
    assert not node.make("ragon-task-a")
    assert node.slots == {"ragon-task-a": 0}
    assert "table:ragon_task_0" in kernel.owned
    kernel.fail_on = None
    assert not egress(kernel, tries=1)[0].make("ragon-task-b")
    kernel.stuck.clear()
    node.drop("ragon-task-a")
    assert not node.slots and not kernel.owned
    assert kernel.existing.isdisjoint(kernel.deleted)


def test_retry_does_not_remove_a_resource_again_after_confirming_its_deletion():
    node, kernel = egress()
    assert node.make("ragon-task-a")
    kernel.stuck.add("ip netns delete ragon-task-a")
    node.drop("ragon-task-a")
    kernel.existing.add("link:rth0")
    kernel.deleted.clear()
    kernel.stuck.clear()
    node.drop("ragon-task-a")
    assert "link:rth0" not in kernel.deleted and node.slots == {}


def test_lost_table_delete_reply_cannot_release_another_workers_reservation():
    first, kernel = egress()
    second, _ = egress(kernel, tries=1)
    assert first.make("ragon-task-a")

    def lost_reply(argv, stdin=""):
        result = kernel(argv, stdin)
        if argv[:3] == ["nft", "delete", "table"]:
            assert second.make("ragon-task-b")
            raise OSError("reply lost")
        return result

    first.run = lost_reply
    first.drop("ragon-task-a")
    first.run = kernel
    first.drop("ragon-task-a")
    assert first.slots == {}
    assert {"link:rth0", "table:ragon_task_0", "netns:ragon-task-b"} == kernel.owned


def test_runner_rejects_excess_output_before_accepting_a_successful_inventory():
    rc, out = subprocess_runner(
        [sys.executable, "-c", "import sys; sys.stdout.write(' ' * 262145 + '[]')"]
    )
    assert rc != 0 and out == ""


def test_colliding_workspace_and_stale_release_preserve_the_live_task(tmp_path):
    first, kernel = egress()
    second, _ = egress(kernel, tries=1)
    root = str(tmp_path / "jobs")
    left = Isolation(root, first.make, first.drop)
    right = Isolation(root, second.make, second.drop)
    space = left.create("work")
    assert space is not None
    marker = space.work / "marker"
    marker.write_text("active")
    assert right.create("work") is None
    assert marker.read_text() == "active"
    left.release(space)
    replacement = right.create("work")
    assert replacement is not None
    marker.write_text("replacement")
    left.release(space)
    assert marker.read_text() == "replacement" and replacement.netns in second.slots


@pytest.mark.parametrize("resource", ["link:rth0", "netns:ragon-task-a"])
def test_confirmed_absence_releases_the_reservation(resource):
    node, kernel = egress()
    assert node.make("ragon-task-a")
    kernel.owned.remove(resource)
    kind, name = resource.split(":")
    kernel.stuck.add(f"ip {kind} delete {name}")
    node.drop("ragon-task-a")
    assert not node.slots and not kernel.owned


@pytest.mark.parametrize(
    "output",
    [
        "{}",
        '{"nftables":[{}]}',
        '{"nftables":[{"table":{"family":"ip","name":"ragon_task_0","handle":true}}]}',
    ],
)
def test_unreadable_table_identity_keeps_the_reservation(output):
    node, kernel = egress()
    assert node.make("ragon-task-a")

    def invalid(argv, stdin=""):
        if argv == ["nft", "-j", "-a", "list", "tables"]:
            return 0, output
        return kernel(argv, stdin)

    node.run = invalid
    node.drop("ragon-task-a")
    assert node.slots == {"ragon-task-a": 0} and kernel.owned == {"table:ragon_task_0"}
    node.run = kernel
    node.drop("ragon-task-a")
    assert not node.slots and not kernel.owned


def _contend_for_slot(peer):
    """Run a separate worker against the kernel stand-in served by the parent process."""

    def run(argv, stdin=""):
        peer.send(("command", argv, stdin))
        return peer.recv()

    with peer:
        contender = TaskEgress(PRIMARY, PORT, run, tries=1)
        peer.send(("result", contender.make("ragon-task-b"), contender.slots))


def _assert_reservation_refuses_process(kernel):
    context = multiprocessing.get_context("spawn")
    local, peer = context.Pipe()
    worker = context.Process(target=_contend_for_slot, args=(peer,))
    worker.start()
    peer.close()
    try:
        assert local.poll(10)
        kind, argv, stdin = local.recv()
        assert (kind, argv) == ("command", ["nft", "create", "table", "ip", "ragon_task_0"])
        result = kernel(argv, stdin)
        assert result == (1, "exists")
        local.send(result)
        assert local.poll(10)
        assert local.recv() == ("result", False, {})
    finally:
        local.close()
        worker.join(timeout=10)
        if worker.is_alive():
            worker.terminate()
            worker.join(timeout=10)
        assert worker.exitcode == 0


@pytest.mark.parametrize("partial", [False, True], ids=["normal-drop", "failed-setup"])
def test_separate_process_can_only_reuse_the_slot_after_confirmed_cleanup(partial):
    first, kernel = egress()
    if partial:
        kernel.fail_on = "ip addr add"
        kernel.stuck.add("ip link delete rth0")
        assert not first.make("ragon-task-a")
        kernel.stuck.clear()
        kernel.fail_on = None
    else:
        assert first.make("ragon-task-a")
    observed = []

    def dropping(argv, stdin=""):
        if argv == ["ip", "netns", "delete", "ragon-task-a"]:
            assert kernel.owned == {"table:ragon_task_0", "netns:ragon-task-a"}
            _assert_reservation_refuses_process(kernel)
            observed.append(True)
        return kernel(argv, stdin)

    first.run = dropping
    first.drop("ragon-task-a")
    assert observed == [True] and not kernel.owned and not first.slots
    assert egress(kernel)[0].make("ragon-task-b")


def test_the_namespace_pattern_refuses_a_trailing_newline():
    from dreamference.remote.cloud_task_egress import NAME_RE

    assert not NAME_RE.match("ragon-task-abc\n")
