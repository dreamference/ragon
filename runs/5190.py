"""Pairs a Mac with a Mac by `ragon node pair`, both ways (runs/5190.sh).

Usage: 5190.py FIXTURE RAGON APART... (`apart` of runs/apart.bash)
"""

import getpass
import os
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

from mac_login import key, serve, tag

INSTALLED = "/usr/local/lib/ragon"
NODES = {
    "a": "aaaaaaaa-0123-4abc-8abc-0123456789ab",
    "b": "bbbbbbbb-0123-4abc-8abc-0123456789ab",
}
REFUSED = 2
PAIRED = "Paired with"
# The login of the person: as sshd starts it, with the installed program where this Mac has it.
LOGIN = """command -v ragon ragon-admin >&2 && { echo "the PATH of ssh leads to a ragon: $PATH" >&2; exit 99; }
exec /bin/zsh -c "$(printf %s "$SSH_ORIGINAL_COMMAND" | sed 's#INSTALLED/#PREFIX/#g')"
"""
fixture, ragon, apart = Path(sys.argv[1]), sys.argv[2], sys.argv[3:]
# sshd cannot start inside a sandbox, so each command of its sessions goes into `apart` by itself:
# the account's shell, zsh, reads this file of the fixture's home before any of them.
ZSHENV = f'[[ -n $APART ]] || APART=1 exec {shlex.join(apart)} /bin/zsh -c "$ZSH_EXECUTION_STRING"\n'
NODE_ID = "/Library/Application Support/Ragon/.config/dreamference/node-id"
if not subprocess.run([*apart, "test", "-r", NODE_ID], check=False).returncode:
    sys.exit("The id of this Mac's node can be read, and both sides would have it")
bare = {"PATH": f"{fixture}/bin:/usr/bin:/bin:/usr/sbin:/sbin", "TMPDIR": f"{fixture}"}
person = key(fixture / "person")
# The person's own ssh settings stay out of it; the first login is by the key in the agent.
(fixture / "bin").mkdir()
(fixture / "bin/ssh").write_text('#!/bin/sh\nexec /usr/bin/ssh -F /dev/null "$@"\n')
(fixture / "bin/ssh").chmod(0o755)
running, ports = [], {}


def step(name: str, right: bool, said: str) -> None:
    """Ends the run unless the step went right."""
    sys.stdout.write(f"{'ok  ' if right else 'FAIL'} {name}\n")
    sys.stdout.flush()
    if not right:
        sys.exit(said[-1500:])


def run(words: list[str], **options: object) -> subprocess.CompletedProcess:
    """Runs a command to its end; what it says is text."""
    return subprocess.run(
        words, capture_output=True, text=True, timeout=120, check=False, **options
    )


def ask(here: str, there: str, request: str) -> subprocess.CompletedProcess:
    """Asks the node `there` with the pairing key of `here`."""
    words = ["ssh", "-F", "none", "-o", "UserKnownHostsFile=/dev/null", "-o", "BatchMode=yes"]
    words += ["-o", "IdentitiesOnly=yes", "-o", "StrictHostKeyChecking=no"]
    words += ["-p", f"{ports[there]}", "-i", f"{fixture / here}/account/.ssh/ragon-node_ed25519"]
    return run([*words, f"{getpass.getuser()}@127.0.0.1", request])


try:
    agent = subprocess.Popen(
        ["ssh-agent", "-D", "-a", fixture / "agent"], stdout=subprocess.DEVNULL
    )
    running.append(agent)
    for name, node in NODES.items():
        mac = fixture / name
        for folder in ("prefix/bin", "account/.ssh", "account/.config/dreamference"):
            (mac / folder).mkdir(parents=True)
        shutil.copy2(ragon, mac / "prefix/bin/ragon")
        (mac / "account/.config/dreamference/node-id").write_text(node)
        (mac / "account/.zshenv").write_text(ZSHENV)
        (mac / "login").write_text(
            LOGIN.replace("INSTALLED", INSTALLED).replace("PREFIX", f"{mac}/prefix")
        )
        (mac / "account/.ssh/authorized_keys").write_text(
            f'command="/bin/sh {mac}/login" {person}\n'
        )
        server, ports[name] = serve(mac / "sshd", mac / "account")
        running.append(server)
    bare["SSH_AUTH_SOCK"] = f"{fixture}/agent"
    added = run(["ssh-add", f"{fixture}/person"], env={**os.environ, **bare})
    step("the person's key is in an agent", added.returncode == 0, added.stderr)
    for here, there in (("a", "b"), ("b", "a")):
        home = fixture / here / "account"
        pair = [f"{fixture / here}/prefix/bin/ragon", "node", "pair"]
        done = run(
            [*apart, *pair, f"{getpass.getuser()}@127.0.0.1", f"{ports[there]}"],
            env={**bare, "HOME": f"{home}"},
        )  # fmt: skip
        said = done.stdout + done.stderr
        step(f"{here} pairs with {there}", done.returncode == 0 and PAIRED in said, said)
        record = home / f".config/dreamference/nodes/{NODES[there]}.json"
        step(f"{here} has the record of {there}", record.is_file(), f"{record} is not there")
        own = (home / ".ssh/ragon-node_ed25519.pub").read_text()
        forced = f'command="{fixture / there}/prefix/bin/ragon node serve-job --key {tag(own)}",'
        let_in = (fixture / there / "account/.ssh/authorized_keys").read_text()
        step(f"{there} lets the key in for its own ragon", forced in let_in, let_in)
        info = ask(here, there, "info")
        step(f"{there} answers the key of {here}", NODES[there] in info.stdout, info.stderr)
        other = ask(here, there, "cat /etc/passwd")
        step(
            f"{there} refuses anything else",
            (other.returncode, other.stdout) == (REFUSED, ""),
            other.stdout,
        )
finally:
    for process in running:
        process.kill()
        process.wait()
