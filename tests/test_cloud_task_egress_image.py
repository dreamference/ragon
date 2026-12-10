"""The task image and the egress rule (remote sessions RS4 follow-up, RS-1, T12), on stand-ins.

Nothing here is run as root and no command reaches the machine: the namespace code takes a `Run`
seam, and a stand-in kernel keeps what the commands "applied" so the read-back can be checked.
"""

import re
from pathlib import Path

import pytest

from dreamference.remote import cloud_task_image as image
from dreamference.remote.cloud_task_egress import FORWARD_FILE, SLOTS, TaskEgress, subprocess_runner
from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_rules import IMAGE
from dreamference.remote.cloud_task_sandbox import Sandbox

PRIMARY, PORT = "10.20.30.40", 8000


class Kernel:
    """Records every command, keeps the rules a command applied, and can fail one on demand."""

    def __init__(self, fail_on=None, forward="1", hide_rules=False):
        self.log: list[list[str]] = []
        self.inside: dict[str, str] = {}
        self.host: dict[str, str] = {}
        self.fail_on = fail_on
        self.forward = forward
        self.hide_rules = hide_rules

    def __call__(self, argv, stdin=""):
        self.log.append(argv)
        if (
            self.fail_on
            and self.fail_on in " ".join(argv)
            and argv[:3] != ["nft", "delete", "table"]
        ):
            return 1, ""
        if argv[:3] == ["ip", "netns", "exec"] and argv[4:7] == ["nft", "-f", "-"]:
            self.inside[argv[3]] = stdin
        elif argv[:3] == ["nft", "-f", "-"]:
            slot = re.search(r"table ip ragon_task_(\d+)", stdin).group(1)
            self.host[slot] = stdin
        elif argv[-2:] == ["list", "ruleset"]:
            return 0, "" if self.hide_rules else self.inside.get(argv[3], "")
        elif argv[-4:-1] == ["list", "table", "ip"]:
            return 0, "" if self.hide_rules else self.host.get(argv[-1].rsplit("_", 1)[1], "")
        elif argv == ["cat", FORWARD_FILE]:
            return 0, self.forward + "\n"
        elif argv[:3] == ["ip", "netns", "delete"]:
            self.inside.pop(argv[3], None)
        return 0, ""


def egress(kernel=None, primary=PRIMARY, port=PORT):
    kernel = kernel or Kernel()
    return TaskEgress(primary, port, kernel), kernel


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
    first = kernel.log[0]
    assert first == ["ip", "netns", "add", "ragon-task-a"]
    assert PRIMARY in kernel.inside["ragon-task-a"] and "ragon_task_1" in kernel.host["1"]
    # The rules go in before the read-back, and the namespace rules before the host's forward rule.
    flat = [" ".join(c) for c in kernel.log[:14]]
    assert flat.index("ip netns exec ragon-task-a nft -f -") < flat.index("nft -f -")
    assert flat.index("nft -f -") < flat.index(
        "ip netns exec ragon-task-a nft --numeric-priority list ruleset"
    )


def test_every_failing_command_leaves_nothing_behind():
    node, kernel = egress()
    steps = [argv for argv, _ in node.setup_commands("ragon-task-x", 0)]
    for step in steps:
        node, kernel = egress(Kernel(fail_on=" ".join(step)))
        assert node.make("ragon-task-x") is False
        assert node.slots == {}
        deleted = [
            " ".join(c) for c in kernel.log if c[1:3] in (["netns", "delete"], ["link", "delete"])
        ]
        assert "ip netns delete ragon-task-x" in deleted and "ip link delete rth0" in deleted
        assert ["nft", "delete", "table", "ip", "ragon_task_0"] in kernel.log


@pytest.mark.parametrize("what", ["rules_missing", "no_forwarding"])
def test_a_namespace_whose_rules_cannot_be_read_back_is_refused_and_removed(what):
    kernel = Kernel(
        hide_rules=what == "rules_missing", forward="0" if what == "no_forwarding" else "1"
    )
    node, _ = egress(kernel)
    assert node.make("ragon-task-a") is False
    assert node.slots == {} and ["ip", "netns", "delete", "ragon-task-a"] in kernel.log


def test_a_rule_that_allows_more_than_the_primary_fails_the_read_back():
    kernel = Kernel()
    node, _ = egress(kernel)
    original = kernel.__call__

    def widened(argv, stdin=""):
        if argv[:3] == ["ip", "netns", "exec"] and argv[4:7] == ["nft", "-f", "-"]:
            stdin = stdin.replace("policy drop", "policy accept")
        return original(argv, stdin)

    node.run = widened
    assert node.make("ragon-task-a") is False


@pytest.mark.parametrize(
    "name",
    ["", "task", "ragon-task-", "ragon-task-a b", "ragon-task-a;rm", "ragon-task-../x", None, 7],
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
    assert kernel.log.count(["nft", "delete", "table", "ip", "ragon_task_0"]) == 1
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
        if "list" in argv and ("ruleset" in argv) == (layer == "inside"):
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
    assert (["nft", "delete", "table", "ip", "ragon_task_1"] in kernel.log) is (not accepted)
    assert ["nft", "delete", "table", "ip", "ragon_task_0"] not in kernel.log
