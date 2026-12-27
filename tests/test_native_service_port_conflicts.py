"""Exercise the native node listeners on CPU using the release's binaries and shared service code."""

import hashlib
import json
import os
import socket
import subprocess
import sys
from pathlib import Path

import pytest

from tests.test_cluster_certificates import NODE, authority, nodes, primary  # noqa: F401 - fixtures
from tests.test_service_port_conflicts import (
    DEADLINE,
    LOCAL,
    REMEDY,
    MissingAdvice,
    StillServing,
    pair,
)


def executable(variable, built_example):
    path = os.environ.get(variable)
    if not path:
        pytest.skip(f"set {variable} to the binary built from the checkout")
    assert Path(path).is_file(), path
    return built_example(path)


def result(command, port, tmp_path, companion=None):
    """The holder stays in the pytest process; never count a fixture error as xfail."""
    env = dict(
        os.environ,
        HOME=str(tmp_path),
        CODEX_HOME=str(tmp_path / "profile"),
        XDG_CONFIG_HOME=str(tmp_path / "config"),
        XDG_DATA_HOME=str(tmp_path / "data"),
    )
    env.pop("RAGON_NODE_SERVICE", None)
    with subprocess.Popen(
        command, env=env, cwd=tmp_path, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
    ) as child:
        try:
            output, _ = child.communicate(timeout=DEADLINE)
        except subprocess.TimeoutExpired:
            serving = False
            if companion is not None:
                with socket.socket() as probe:
                    probe.settimeout(1)
                    serving = probe.connect_ex((LOCAL, companion)) == 0
            child.kill()
            output, _ = child.communicate(timeout=DEADLINE)
            assert str(port) in output and "in use" in output.lower(), output
            raise StillServing(
                f"port {port} refused, companion accepting={serving}: {output}"
            ) from None
    assert child.returncode > 0, (child.returncode, output)
    assert any(word in output.lower() for word in ("in use", "not free", "taken", "addrinuse")), (
        output
    )
    if companion is not None:
        with socket.socket() as probe:
            probe.bind((LOCAL, companion))
    return output


def advice(output, port):
    if str(port) not in output or not REMEDY.search(output):
        raise MissingAdvice(output)


@pytest.mark.parametrize("service", ["names", "search", "watch", "native-advisor"])
def test_native_listener_conflict(tmp_path, built_example, service):
    with socket.socket() as holder:
        holder.bind((LOCAL, 0))
        holder.listen()
        port = holder.getsockname()[1]
        address = f"{LOCAL}:{port}"
        if service == "names":
            command = [
                executable("RAGON_NAMES_SERVICE_BINARY", built_example),
                "--listen",
                address,
                "--zone",
                "names.test",
                "--data",
                str(tmp_path / "names"),
            ]
        elif service == "search":
            command = [
                executable("RAGON_SEARCH_SERVICE_BINARY", built_example),
                "--listen",
                address,
            ]
        elif service == "watch":
            command = [
                executable("RAGON_CLUSTER_NODE", built_example),
                str(tmp_path),
                "watch",
                address,
            ]
        else:
            binary = executable("RAGON_CLUSTER_NODE", built_example)
            for name in ("pair", "run", "link"):
                (tmp_path / name).mkdir()
            (tmp_path / "pair/state.json").write_text("")
            engine = tmp_path / "engine"
            engine.write_text("#!/bin/sh\ntouch engine-started\n")
            engine.chmod(0o700)
            stage = {
                "engine": str(engine),
                "build": hashlib.sha256(engine.read_bytes()).hexdigest(),
                "manifest": "m1",
                "split": "24",
                "node": "a" * 32,
            }
            (tmp_path / "link/stage.json").write_text(json.dumps(stage))
            command = [binary, str(tmp_path), "advisor", str(port)]
        output = result(command, port, tmp_path)
        if service == "native-advisor":
            assert not (tmp_path / "engine-started").exists()
            assert "stopped" in (tmp_path / "pair/state.json").read_text()
        advice(output, port)


@pytest.mark.parametrize("held", ["model", "link"])
def test_native_doors_unwind_together(held, nodes, built_example, tmp_path):
    binary = executable("RAGON_CLUSTER_NODE", built_example)
    node = nodes[NODE]
    assert node.certify() == ""
    (node.folder / "paired").touch()
    with pair(1) as (first, second):
        model, link = first.getsockname()[1], second.getsockname()[1]
        holder, companion = (first, second) if held == "model" else (second, first)
        port, free = holder.getsockname()[1], companion.getsockname()[1]
        companion.close()
        cmd = [binary, str(node.kept), "doors", str(model), str(link), "1", "fixture", "build"]
        advice(result(cmd, port, tmp_path, free), port)
