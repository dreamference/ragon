"""`ragon-admin matrix` with Docker, systemd, Tailscale and the homeserver replaced.

`ragon-admin matrix` (specs/DREAMFERENCE_RAGON_CHAT.md §5) with Docker, systemd, Tailscale and the
homeserver replaced: `_run` and `_http` are the module's only ways out, and both are stand-ins here.
"""

import json
import os
import pathlib
import re
import subprocess
from typing import Any

import pytest

from dreamference.chat import matrix_homeserver as mh
from dreamference.chat.matrix_homeserver import MatrixHomeserver


class Machine:
    """A scripted Docker, systemd, Tailscale and tuwunel."""

    def __init__(self, tailnet_name: str = "node.tail1234.ts.net") -> None:
        self.tailnet_name = tailnet_name
        self.runs: list[list[str]] = []
        self.environments: list[dict[str, str] | None] = []
        self.http: list[tuple[str, str, dict[str, Any] | None]] = []
        self.network = False
        self.container = False
        # What `tailscale serve` offers on port 443: a path, and where it leads.
        self.served: dict[str, str] = {}
        self.registered: list[str] = []

    def serve(self, argv: list[str]) -> str:
        if argv[2:] == ["status", "--json"]:
            handlers = {path: {"Proxy": to} for path, to in self.served.items()}
            web = {f"{self.tailnet_name}:443": {"Handlers": handlers}}
            return json.dumps({"TCP": {"443": {"HTTPS": True}}, "Web": web} if handlers else {})
        if argv[-1] != "off":
            self.served["/"] = argv[-1]
        elif "--set-path=/" in argv:
            del self.served["/"]
        else:
            self.served.clear()
        return ""

    def run(  # noqa: C901
        self, argv: list[str], timeout: int = 120, env: dict[str, str] | None = None
    ) -> subprocess.CompletedProcess:
        self.runs.append(argv)
        self.environments.append(env)
        out, code = "", 0
        if argv[:3] == ["tailscale", "status", "--json"]:
            if self.tailnet_name:
                out = json.dumps(
                    {"BackendState": "Running", "Self": {"DNSName": self.tailnet_name + "."}}
                )
            else:
                code = 1
        elif argv[:2] == ["tailscale", "serve"]:
            out = self.serve(argv)
        elif argv[:4] == ["docker", "network", "inspect", mh.MATRIX_NETWORK]:
            code = 0 if self.network else 1
        elif argv[:3] == ["docker", "network", "create"]:
            self.network = True
        elif argv[:2] == ["docker", "inspect"] and argv[-1] == mh.MATRIX_CONTAINER:
            if not self.container:
                code = 1
            elif "-f" in argv and "IPAddress" in argv[3]:
                out = mh.MATRIX_ADDRESS + " "
            elif "-f" in argv:
                out = "true"
        elif argv[:2] == ["docker", "run"]:
            self.container = True
        elif argv[:3] == ["docker", "rm", "-f"]:
            self.container = False
        return subprocess.CompletedProcess(argv, code, out, "")

    def request(
        self,
        method: str,
        url: str,
        body: dict[str, Any] | None = None,
        token: str | None = None,
    ) -> tuple[int, dict[str, Any]]:
        self.http.append((method, url, body))
        assert url.startswith(mh.PROXY_URL), url
        if url.endswith("/versions"):
            return 200, {"versions": ["v1.11"]}
        if url.endswith("/whoami"):
            return (
                (200, {"user_id": f"@ragon:{self.tailnet_name}"})
                if token == "bot-token"
                else (401, {})
            )
        if url.endswith("/register"):
            auth = (body or {}).get("auth")
            if not auth:
                return 401, {
                    "session": "s1",
                    "flows": [{"stages": ["m.login.registration_token"]}],
                    "completed": [],
                }
            assert auth["type"] == "m.login.registration_token" and auth["session"] == "s1"
            if (
                auth["token"]
                != json.loads(
                    pathlib.Path(MatrixHomeserver._path("matrix-admin.json")).read_text(
                        encoding="utf-8"
                    )
                )["registration_token"]
            ):
                return 401, {"errcode": "M_FORBIDDEN"}
            localpart = body["username"]
            self.registered.append(localpart)
            token = "bot-token" if localpart == mh.BOT_LOCALPART else f"{localpart}-token"
            return 200, {"user_id": f"@{localpart}:{self.tailnet_name}", "access_token": token}
        return 404, {}

    def argv(self, *prefix: str) -> list[list[str]]:
        return [argv for argv in self.runs if argv[: len(prefix)] == list(prefix)]


@pytest.fixture
def machine(monkeypatch):
    monkeypatch.delenv("CODEX_HOME", raising=False)
    fake = Machine()
    monkeypatch.setattr(
        MatrixHomeserver,
        "_run",
        classmethod(lambda cls, argv, timeout=120, env=None: fake.run(argv, timeout, env)),
    )
    monkeypatch.setattr(
        MatrixHomeserver,
        "_http",
        classmethod(
            lambda cls, method, url, body=None, token=None: fake.request(method, url, body, token)
        ),
    )
    monkeypatch.setattr(
        "dreamference.node.node_identity.NodeIdentity.read", classmethod(lambda cls: "node-1")
    )
    monkeypatch.setattr(mh.time, "sleep", lambda seconds: None)
    # The sidecar network is ensured with docker calls of its own (not `_run`): on a machine that has
    # the network it is a read, on CI it is `docker network create`, which conftest refuses.
    monkeypatch.setattr(
        "dreamference.chat.sidecar_network.SidecarNetwork.ensure", classmethod(lambda cls: True)
    )
    return fake


def test_start_builds_a_homeserver_with_no_route_out_and_a_bot_account(machine, capsys):
    assert MatrixHomeserver.start() == 0
    created = machine.argv("docker", "network", "create")[0]
    assert "--internal" in created and mh.MATRIX_SUBNET in created
    run = machine.argv("docker", "run")[0]
    assert run[run.index("--network") + 1] == mh.MATRIX_NETWORK
    assert run[run.index("--ip") + 1] == mh.MATRIX_ADDRESS
    assert "--memory=1g" in run and "--memory-swap=1g" in run
    env = [run[i + 1] for i, arg in enumerate(run) if arg == "-e"]
    assert "TUWUNEL_SERVER_NAME=node.tail1234.ts.net" in env
    assert "TUWUNEL_ALLOW_FEDERATION=false" in env
    # The registration token reaches the container through docker's environment, never its argv:
    # any local user can read a process's argv in /proc.
    assert "TUWUNEL_REGISTRATION_TOKEN" in env
    token = machine.environments[machine.runs.index(run)]["TUWUNEL_REGISTRATION_TOKEN"]
    assert len(token) > 30
    assert not [arg for argv in machine.runs for arg in argv if token in arg]
    assert run[-1] == mh.MATRIX_IMAGE and "@sha256:" in mh.MATRIX_IMAGE
    # The loopback proxy points at the container.
    service = pathlib.Path(MatrixHomeserver.unit_dir(), mh.PROXY_SERVICE_UNIT).read_text(
        encoding="utf-8"
    )
    assert f"ExecStart={mh.SOCKET_PROXYD} {mh.MATRIX_ADDRESS}:{mh.MATRIX_PORT}" in service
    socket = pathlib.Path(MatrixHomeserver.unit_dir(), mh.PROXY_SOCKET_UNIT).read_text(
        encoding="utf-8"
    )
    assert "ListenStream=127.0.0.1:6167" in socket
    # tailscale serve fronts the proxy, never the container's address.
    assert machine.argv("tailscale", "serve")[0] == [
        "tailscale",
        "serve",
        "--bg",
        "--https=443",
        mh.PROXY_URL,
    ]
    config = json.loads(
        pathlib.Path(MatrixHomeserver._path("matrix.json")).read_text(encoding="utf-8")
    )
    assert config == {
        "user_id": "@ragon:node.tail1234.ts.net",
        "access_token": "bot-token",
        "homeserver": mh.PROXY_URL,
        "server_name": "node.tail1234.ts.net",
        "allowed": [],
    }
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(pathlib.Path(MatrixHomeserver._path("matrix.json")))
        assert is_private_path(pathlib.Path(MatrixHomeserver.chat_dir()))
    else:
        assert pathlib.Path(MatrixHomeserver._path("matrix.json")).stat().st_mode & 0o777 == 0o600
        assert pathlib.Path(MatrixHomeserver.chat_dir()).stat().st_mode & 0o777 == 0o700
    assert "add-user" in capsys.readouterr().out


def test_a_second_start_reuses_the_container_and_the_bot(machine):
    assert MatrixHomeserver.start() == 0
    assert MatrixHomeserver.start() == 0
    assert len(machine.argv("docker", "run")) == 1
    assert machine.argv("docker", "start", mh.MATRIX_CONTAINER)
    assert machine.registered == [mh.BOT_LOCALPART]


def test_start_refuses_without_a_node_or_without_tailscale(machine, monkeypatch, capsys):
    machine.tailnet_name = ""
    assert MatrixHomeserver.start() == 1
    assert "tailscale up" in capsys.readouterr().out
    assert not machine.argv("docker", "run")
    monkeypatch.setattr(
        "dreamference.node.node_identity.NodeIdentity.read", classmethod(lambda cls: None)
    )
    machine.tailnet_name = "node.tail1234.ts.net"
    assert MatrixHomeserver.start() == 1
    assert "node" in capsys.readouterr().out
    assert not machine.argv("docker", "run")


def test_the_server_name_is_chosen_once_and_a_renamed_machine_is_refused(machine, capsys):
    assert MatrixHomeserver.start() == 0
    machine.tailnet_name = "renamed.tail1234.ts.net"
    machine.runs.clear()
    capsys.readouterr()
    assert MatrixHomeserver.start() == 1
    out = capsys.readouterr().out
    assert "node.tail1234.ts.net" in out and "renamed.tail1234.ts.net" in out
    assert not machine.argv("docker")


def test_add_user_prints_the_password_once_and_stores_none(machine, capsys):
    assert MatrixHomeserver.start() == 0
    capsys.readouterr()
    assert MatrixHomeserver.add_user("owner") == 0
    out = capsys.readouterr().out
    register = [
        body
        for method, url, body in machine.http
        if url.endswith("/register") and body and body.get("username") == "owner"
    ]
    password = register[-1]["password"]
    assert password in out
    for entry in pathlib.Path(MatrixHomeserver.chat_dir()).iterdir():
        assert password not in pathlib.Path(MatrixHomeserver._path(entry.name)).read_text(
            encoding="utf-8"
        ), entry.name
    assert json.loads(
        pathlib.Path(MatrixHomeserver._path("matrix.json")).read_text(encoding="utf-8")
    )["allowed"] == ["@owner:node.tail1234.ts.net"]
    assert MatrixHomeserver.add_user("Bad Name") == 2


def test_push_moves_the_container_to_the_sidecar_network(machine, capsys):
    assert MatrixHomeserver.start() == 0
    machine.runs.clear()
    assert MatrixHomeserver.set_push(True) == 0
    assert machine.argv("docker", "rm", "-f", mh.MATRIX_CONTAINER)
    run = machine.argv("docker", "run")[0]
    assert run[run.index("--network") + 1] == "dreamference-sidecars"
    assert "--ip" not in run
    assert "push" in capsys.readouterr().out.lower()


def test_remove_needs_yes_and_then_deletes_everything(machine):
    assert MatrixHomeserver.start() == 0
    # The bridge's sync position and rooms, written by `ragon chat`.
    pathlib.Path(MatrixHomeserver._path("matrix-state.json")).write_text("{}", encoding="utf-8")
    machine.runs.clear()
    assert MatrixHomeserver.remove(False) == 1
    assert not machine.runs
    assert MatrixHomeserver.remove(True) == 0
    # The tailnet stops offering the name and the proxy stops listening before the data goes.
    assert machine.argv("tailscale", "serve", "--https=443", "off")
    assert machine.argv("systemctl", "--user", "disable", "--now", mh.PROXY_SOCKET_UNIT)
    assert machine.argv("systemctl", "--user", "stop", mh.PROXY_SERVICE_UNIT)
    assert machine.argv("docker", "volume", "rm", mh.MATRIX_VOLUME)
    assert machine.argv("docker", "network", "rm", mh.MATRIX_NETWORK)
    assert not pathlib.Path(MatrixHomeserver._path("matrix.json")).exists()
    assert not pathlib.Path(MatrixHomeserver._path("matrix-admin.json")).exists()
    assert not pathlib.Path(MatrixHomeserver._path("matrix-state.json")).exists()
    for unit in (mh.PROXY_SOCKET_UNIT, mh.PROXY_SERVICE_UNIT):
        assert not pathlib.Path(MatrixHomeserver.unit_dir(), unit).exists()


@pytest.mark.parametrize(
    "others", [{"/": "http://127.0.0.1:8080"}, {"/": mh.PROXY_URL, "/app": "http://127.0.0.1:8080"}]
)
@pytest.mark.parametrize("remove", [False, True])
def test_stop_and_remove_leave_what_else_tailscale_offers_on_port_443(machine, others, remove):
    assert MatrixHomeserver.start() == 0
    machine.served = dict(others)
    assert (MatrixHomeserver.remove(True) if remove else MatrixHomeserver.stop()) == 0
    assert machine.served == {path: to for path, to in others.items() if to != mh.PROXY_URL}


@pytest.mark.parametrize("silent", ["status", "garbled", "off", "timeout"])
@pytest.mark.parametrize("remove", [False, True])
def test_stop_and_remove_say_when_tailscale_does_not_confirm(
    machine, monkeypatch, capsys, silent, remove
):
    """The homeserver itself is stopped all the same."""
    assert MatrixHomeserver.start() == 0
    base_run = machine.run

    def run(argv, timeout=120, env=None):
        if argv[:2] == ["tailscale", "serve"]:
            if silent == "timeout":
                raise subprocess.TimeoutExpired(argv, timeout)
            if silent == "garbled":
                return subprocess.CompletedProcess(argv, 0, "[1]", "")
            if silent in argv:
                return subprocess.CompletedProcess(argv, 1, "", "no answer")
        return base_run(argv, timeout, env)

    monkeypatch.setattr(
        MatrixHomeserver, "_run", classmethod(lambda cls, argv, timeout=120, env=None: run(argv))
    )
    machine.runs.clear()
    assert (MatrixHomeserver.remove(True) if remove else MatrixHomeserver.stop()) == 1
    out = capsys.readouterr().out
    assert "`tailscale serve status`" in out
    assert ("are deleted" in out) == remove
    assert "The Matrix homeserver is stopped" not in out
    assert machine.argv("docker", *(("rm", "-f") if remove else ("stop",)), mh.MATRIX_CONTAINER)
    if silent != "off":
        assert not any(argv[-1] == "off" for argv in machine.runs)


def test_stop_without_tailscale_has_nothing_to_take_down(machine, monkeypatch, capsys):
    assert MatrixHomeserver.start() == 0
    base_run = machine.run

    def run(argv, timeout=120, env=None):
        if argv[0] == "tailscale":
            return subprocess.CompletedProcess(argv, 127, "", "not found")
        return base_run(argv, timeout, env)

    monkeypatch.setattr(
        MatrixHomeserver, "_run", classmethod(lambda cls, argv, timeout=120, env=None: run(argv))
    )
    assert MatrixHomeserver.stop() == 0
    assert "tailscale serve" not in capsys.readouterr().out


def test_stop_turns_it_off_until_the_next_start(machine):
    # Off means off across a reboot: the socket is disabled, not only stopped, and the tailnet no
    # longer offers the name. The accounts stay.
    assert MatrixHomeserver.start() == 0
    machine.runs.clear()
    assert MatrixHomeserver.stop() == 0
    assert machine.argv("tailscale", "serve", "--https=443", "off")
    assert machine.argv("systemctl", "--user", "disable", "--now", mh.PROXY_SOCKET_UNIT)
    # A proxy the socket already started keeps serving until it is stopped too.
    assert machine.argv("systemctl", "--user", "stop", mh.PROXY_SERVICE_UNIT)
    assert machine.argv("docker", "stop", mh.MATRIX_CONTAINER)
    assert not any("volume" in argv for argv in machine.runs)
    assert pathlib.Path(MatrixHomeserver._path("matrix-admin.json")).exists()


def test_the_cli_routes_matrix_commands(machine, monkeypatch):
    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    called = []
    monkeypatch.setattr(
        MatrixHomeserver, "add_user", classmethod(lambda cls, name: called.append(name) or 0)
    )
    with pytest.raises(SystemExit) as exit_info:
        DreamferenceCLIController.run_cli(["matrix", "add-user", "owner"])
    assert exit_info.value.code == 0
    assert called == ["owner"]


# --- the seams themselves ------------------------------------------------------------------


def test_a_missing_program_is_a_failed_step_not_an_exception(monkeypatch):
    def gone(*args, **kwargs):
        raise FileNotFoundError("tailscale")

    monkeypatch.setattr(mh.subprocess, "run", gone)
    result = MatrixHomeserver._run(["tailscale", "status"])
    assert result.returncode == 127 and "tailscale" in result.stderr


class _Reply:
    def __init__(self, status, body):
        self.status = status
        self._body = body

    def read(self):
        return self._body

    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False


def test_an_http_request_carries_the_bearer_token_and_json_body(monkeypatch):
    seen = {}

    def urlopen(request, timeout=None):
        seen["auth"] = request.get_header("Authorization")
        seen["body"] = request.data
        return _Reply(200, b"")

    monkeypatch.setattr(mh.urllib.request, "urlopen", urlopen)
    assert MatrixHomeserver._http("POST", mh.PROXY_URL + "/x", {"a": 1}, token="t0k") == (200, {})
    assert seen["auth"] == "Bearer t0k" and json.loads(seen["body"]) == {"a": 1}


def test_an_http_error_with_a_json_body_returns_the_body(monkeypatch):
    import io
    import urllib.error

    def urlopen(request, timeout=None):
        raise urllib.error.HTTPError(
            request.full_url, 403, "no", {}, io.BytesIO(b'{"errcode":"M_FORBIDDEN"}')
        )

    monkeypatch.setattr(mh.urllib.request, "urlopen", urlopen)
    assert MatrixHomeserver._http("GET", mh.PROXY_URL + "/x") == (403, {"errcode": "M_FORBIDDEN"})


def test_an_http_error_with_an_html_body_returns_an_empty_answer(monkeypatch):
    import io
    import urllib.error

    def urlopen(request, timeout=None):
        raise urllib.error.HTTPError(
            request.full_url, 502, "bad", {}, io.BytesIO(b"<html>bad gateway")
        )

    monkeypatch.setattr(mh.urllib.request, "urlopen", urlopen)
    assert MatrixHomeserver._http("GET", mh.PROXY_URL + "/x") == (502, {})


def test_an_unreachable_or_non_json_homeserver_answers_status_zero(monkeypatch):
    import urllib.error

    def refused(request, timeout=None):
        raise urllib.error.URLError("refused")

    monkeypatch.setattr(mh.urllib.request, "urlopen", refused)
    assert MatrixHomeserver._http("GET", mh.PROXY_URL + "/x") == (0, {})
    monkeypatch.setattr(
        mh.urllib.request, "urlopen", lambda r, timeout=None: _Reply(200, b"<html>")
    )
    assert MatrixHomeserver._http("GET", mh.PROXY_URL + "/x") == (0, {})


def test_a_corrupt_or_non_object_config_file_reads_as_empty(machine):
    pathlib.Path(MatrixHomeserver.chat_dir()).mkdir(exist_ok=True, parents=True)
    for text in ("{broken", "[1, 2]", ""):
        with pathlib.Path(MatrixHomeserver._path("matrix.json")).open(
            "w", encoding="utf-8"
        ) as handle:
            handle.write(text)
        assert MatrixHomeserver._load("matrix.json") == {}


def test_a_saved_file_replaces_the_old_one_whole_and_leaves_no_staging_file(machine):
    MatrixHomeserver._save("matrix.json", {"a": 1})
    MatrixHomeserver._save("matrix.json", {"b": 2})
    assert MatrixHomeserver._load("matrix.json") == {"b": 2}
    assert [p.name for p in pathlib.Path(MatrixHomeserver.chat_dir()).iterdir()] == ["matrix.json"]


# --- Tailscale and Docker answers ----------------------------------------------------------


def _stub_run(monkeypatch, stdout="", returncode=0):
    monkeypatch.setattr(
        MatrixHomeserver,
        "_run",
        classmethod(
            lambda cls, argv, timeout=120: subprocess.CompletedProcess(argv, returncode, stdout, "")
        ),
    )


def test_a_tailscale_that_is_stopped_or_unreadable_gives_no_name(monkeypatch):
    for out in (
        "not json",
        json.dumps({"BackendState": "Stopped", "Self": {"DNSName": "n.ts.net."}}),
        json.dumps({"BackendState": "Running", "Self": None}),
        json.dumps({"BackendState": "Running", "Self": {"DNSName": "."}}),
    ):
        _stub_run(monkeypatch, out)
        assert MatrixHomeserver.tailscale_name() is None


def test_a_tailscale_that_cannot_run_gives_no_name(monkeypatch):
    def broken(cls, argv, timeout=120):
        raise subprocess.TimeoutExpired(argv, timeout)

    monkeypatch.setattr(MatrixHomeserver, "_run", classmethod(broken))
    assert MatrixHomeserver.tailscale_name() is None


def test_the_container_address_is_none_when_docker_says_nothing(monkeypatch):
    _stub_run(monkeypatch, "  \n")
    assert MatrixHomeserver.container_address() is None
    _stub_run(monkeypatch, "172.20.0.2 ", returncode=1)
    assert MatrixHomeserver.container_address() is None
    _stub_run(monkeypatch, "172.20.0.2 ")
    assert MatrixHomeserver.container_address() == "172.20.0.2"


def test_the_network_of_the_same_name_is_not_the_container(monkeypatch):
    def network_only(cls, command, timeout=60):
        typed = command[1:4] == ["inspect", "--type", "container"]
        return subprocess.CompletedProcess(command, 1 if typed else 0, "", "")

    monkeypatch.setattr(MatrixHomeserver, "_run", classmethod(network_only))
    assert MatrixHomeserver.container_exists() is False


def test_a_stopped_container_is_not_running(monkeypatch):
    _stub_run(monkeypatch, "false\n")
    assert MatrixHomeserver.container_running() is False


def test_the_push_command_joins_the_sidecar_network_without_a_fixed_address():
    from dreamference.chat.sidecar_network import SIDECAR_NETWORK

    argv = MatrixHomeserver.run_command("n.ts.net", push=True)
    assert argv[argv.index("--network") + 1] == SIDECAR_NETWORK and "--ip" not in argv
    assert "TUWUNEL_ALLOW_FEDERATION=false" in argv


# --- account creation ----------------------------------------------------------------------


def _scripted_http(monkeypatch, answers):
    sent = []

    def request(cls, method, url, body=None, token=None):
        sent.append(body)
        return answers[min(len(sent), len(answers)) - 1]

    monkeypatch.setattr(MatrixHomeserver, "_http", classmethod(request))
    return sent


def test_registration_answers_the_dummy_stage_after_the_token_stage(monkeypatch):
    sent = _scripted_http(
        monkeypatch,
        [
            (401, {"session": "s"}),
            (401, {"session": "s", "completed": ["m.login.registration_token"]}),
            (200, {"user_id": "@a:x", "access_token": "t"}),
        ],
    )
    assert MatrixHomeserver.register("a", "pw", "reg-token")["access_token"] == "t"
    assert sent[1]["auth"] == {
        "type": "m.login.registration_token",
        "session": "s",
        "token": "reg-token",
    }
    assert sent[2]["auth"] == {"type": "m.login.dummy", "session": "s"}


def test_registration_gives_up_on_a_refusal_that_is_not_a_challenge(monkeypatch):
    _scripted_http(monkeypatch, [(400, {"errcode": "M_USER_IN_USE"})])
    assert MatrixHomeserver.register("a", "pw", "tok") is None
    _scripted_http(monkeypatch, [(401, {"errcode": "M_FORBIDDEN"})])  # 401 without a session
    assert MatrixHomeserver.register("a", "pw", "tok") is None
    _scripted_http(monkeypatch, [(0, {})])
    assert MatrixHomeserver.register("a", "pw", "tok") is None


def test_registration_stops_after_three_stages_that_never_finish(monkeypatch):
    sent = _scripted_http(monkeypatch, [(401, {"session": "s"})])
    assert MatrixHomeserver.register("a", "pw", "tok") is None
    assert len(sent) == 4  # the first request plus three answers


def test_a_generated_password_is_twenty_characters_in_four_groups():
    password = MatrixHomeserver.password()
    groups = password.split("-")
    assert len(groups) == 4 and all(len(group) == 5 and group.isalnum() for group in groups)


def test_waiting_for_the_homeserver_gives_up_at_the_deadline(monkeypatch):
    clock = iter(range(1000))
    monkeypatch.setattr(mh.time, "monotonic", lambda: next(clock))
    monkeypatch.setattr(mh.time, "sleep", lambda s: None)
    monkeypatch.setattr(MatrixHomeserver, "_http", classmethod(lambda cls, *a, **k: (0, {})))
    assert MatrixHomeserver.wait_until_answering(seconds=3) is False


# --- start's failure paths -----------------------------------------------------------------


def test_start_stops_when_the_internal_network_cannot_be_created(machine, monkeypatch, capsys):
    monkeypatch.setattr(MatrixHomeserver, "ensure_network", classmethod(lambda cls: False))
    assert MatrixHomeserver.start() == 1
    assert "internal Docker network" in capsys.readouterr().out
    assert not machine.argv("docker", "run")


def test_start_reports_why_the_container_did_not_start(machine, monkeypatch, capsys):
    real = machine.run

    def run(argv, timeout=120, env=None):
        if argv[:2] == ["docker", "run"]:
            return subprocess.CompletedProcess(argv, 125, "", "no space left on device")
        return real(argv, timeout, env)

    machine.run = run
    assert MatrixHomeserver.start() == 1
    assert "no space left" in capsys.readouterr().out


def test_start_stops_when_the_loopback_proxy_will_not_start(machine, monkeypatch, capsys):
    monkeypatch.setattr(MatrixHomeserver, "install_proxy", classmethod(lambda cls, target: False))
    assert MatrixHomeserver.start() == 1
    assert "loopback proxy" in capsys.readouterr().out
    assert not machine.argv("tailscale", "serve")


def test_start_stops_when_the_homeserver_never_answers(machine, monkeypatch, capsys):
    monkeypatch.setattr(
        MatrixHomeserver, "wait_until_answering", classmethod(lambda cls, seconds=60: False)
    )
    assert MatrixHomeserver.start() == 1
    assert "not answering" in capsys.readouterr().out


def test_start_stops_when_the_bot_account_cannot_be_made(machine, monkeypatch, capsys):
    monkeypatch.setattr(MatrixHomeserver, "register", classmethod(lambda cls, *a: None))
    assert MatrixHomeserver.start() == 1
    assert "bot account" in capsys.readouterr().out
    assert not pathlib.Path(MatrixHomeserver._path("matrix.json")).exists()


def test_start_makes_a_new_bot_when_the_stored_token_no_longer_works(machine):
    MatrixHomeserver._save(
        "matrix.json", {"access_token": "stale", "user_id": "@old:x", "allowed": ["@me:x"]}
    )
    assert MatrixHomeserver.start() == 0
    config = MatrixHomeserver._load("matrix.json")
    assert config["access_token"] == "bot-token" and config["allowed"] == ["@me:x"]


def test_start_warns_but_succeeds_when_tailscale_serve_is_refused(machine, capsys):
    real = machine.run

    def run(argv, timeout=120, env=None):
        if argv[:2] == ["tailscale", "serve"]:
            return subprocess.CompletedProcess(argv, 1, "", "HTTPS not enabled")
        return real(argv, timeout, env)

    machine.run = run
    assert MatrixHomeserver.start() == 0
    out = capsys.readouterr().out
    assert "HTTPS not enabled" in out and "is running as" in out


# --- the other commands --------------------------------------------------------------------


def test_add_user_refuses_names_that_are_not_plain_local_parts(machine, capsys):
    for bad in ("Owner", "a b", "", "x" * 65, "a:b", "../x"):
        assert MatrixHomeserver.add_user(bad) == 2
    assert not machine.http


def test_add_user_needs_a_homeserver_first(machine, capsys):
    assert MatrixHomeserver.add_user("owner") == 1
    assert "matrix start" in capsys.readouterr().out
    assert not machine.http


def test_add_user_reports_a_name_that_could_not_be_created(machine, monkeypatch, capsys):
    assert MatrixHomeserver.start() == 0
    monkeypatch.setattr(MatrixHomeserver, "register", classmethod(lambda cls, *a: None))
    assert MatrixHomeserver.add_user("owner") == 1
    assert "taken" in capsys.readouterr().out


def test_adding_the_same_user_twice_allows_it_once(machine):
    assert MatrixHomeserver.start() == 0
    assert MatrixHomeserver.add_user("owner") == 0
    assert MatrixHomeserver.add_user("owner") == 0
    assert MatrixHomeserver._load("matrix.json")["allowed"] == ["@owner:node.tail1234.ts.net"]


def test_push_needs_a_homeserver_first(machine, capsys):
    assert MatrixHomeserver.set_push(True) == 1
    assert not machine.runs


def test_status_before_setup_says_so(machine, capsys):
    assert MatrixHomeserver.status() == 0
    assert "not set up" in capsys.readouterr().out


def test_status_names_the_server_the_bot_and_who_is_allowed(machine, capsys):
    assert MatrixHomeserver.start() == 0
    assert MatrixHomeserver.add_user("owner") == 0
    capsys.readouterr()
    assert MatrixHomeserver.status() == 0
    out = capsys.readouterr().out
    assert "node.tail1234.ts.net" in out and "internal, no route out" in out
    assert "@owner:node.tail1234.ts.net" in out and "running" in out


def test_remove_still_finishes_when_the_files_are_already_gone(machine):
    assert MatrixHomeserver.remove(True) == 0
    assert machine.argv("docker", "rm", "-f", mh.MATRIX_CONTAINER)


def test_a_bot_token_the_homeserver_did_not_answer_for_is_kept(machine):
    # Only a 401 says the token is gone; a reply that never came must not re-register the bot,
    # which the homeserver refuses since the name is taken.
    assert MatrixHomeserver.start() == 0
    answer = machine.request

    def unreachable_whoami(method, url, body=None, token=None):
        return (0, {}) if url.endswith("/whoami") else answer(method, url, body, token)

    machine.request = unreachable_whoami
    assert MatrixHomeserver.start() == 0
    assert machine.registered == [mh.BOT_LOCALPART]


# -- the overlay path ---------------------------------------------------------------------------

OVERLAY_NAME = "ragon-node-1.netbird.selfhosted"


@pytest.fixture
def overlay(machine, monkeypatch, tmp_path):
    """A node with remote access: the overlay name, an address on wt0, socat, and a certificate."""
    from dreamference.chat.matrix_certificate_authority import MatrixCertificateAuthority

    real = machine.run
    state = {"socat": True, "address": "198.51.100.7"}

    def run(argv, timeout=120, env=None):
        if argv[:2] == ["socat", "-V"]:
            machine.runs.append(argv)
            return subprocess.CompletedProcess(argv, 0 if state["socat"] else 127, "", "")
        if argv[:1] == ["ip"]:
            machine.runs.append(argv)
            if not state["address"]:
                return subprocess.CompletedProcess(argv, 1, "", "")
            info = [{"addr_info": [{"local": state["address"]}]}]
            return subprocess.CompletedProcess(argv, 0, json.dumps(info), "")
        return real(argv, timeout, env)

    machine.run = run
    machine.state = state
    monkeypatch.setattr(MatrixHomeserver, "overlay_name", classmethod(lambda cls: OVERLAY_NAME))
    monkeypatch.setattr(MatrixHomeserver, "unit_dir", classmethod(lambda cls: str(tmp_path)))
    issued = []

    def ensure(label, names, renew_before_days=60):
        issued.append((label, names))
        return pathlib.PurePosixPath("/c/matrix.crt"), pathlib.PurePosixPath("/c/matrix.key")

    monkeypatch.setattr(
        MatrixCertificateAuthority,
        "ensure_certificate",
        classmethod(lambda cls, label, names, renew_before_days=60: ensure(label, names)),
    )
    machine.issued = issued
    machine.units = tmp_path
    return machine


def test_a_new_homeserver_on_a_node_with_remote_access_is_named_for_the_overlay(overlay, capsys):
    assert MatrixHomeserver.start() == 0
    run = overlay.argv("docker", "run")[0]
    assert f"TUWUNEL_SERVER_NAME={OVERLAY_NAME}" in [
        run[i + 1] for i, arg in enumerate(run) if arg == "-e"
    ]
    assert overlay.issued == [("matrix", [OVERLAY_NAME])]
    assert not overlay.argv("tailscale", "serve"), "no tailscale serve on the overlay path"
    unit = (overlay.units / mh.TLS_SERVICE_UNIT).read_text(encoding="utf-8")
    assert "bind=198.51.100.7" in unit and f"OPENSSL-LISTEN:{mh.TLS_PORT}" in unit
    assert "cert=/c/matrix.crt,key=/c/matrix.key" in unit
    assert f"TCP:127.0.0.1:{mh.MATRIX_PORT}" in unit
    assert ["systemctl", "--user", "restart", mh.TLS_SERVICE_UNIT] in overlay.runs
    assert f"https://{OVERLAY_NAME}:{mh.TLS_PORT}" in capsys.readouterr().out


def test_an_existing_tailnet_homeserver_keeps_its_name_and_its_serve(overlay):
    MatrixHomeserver._save(
        "matrix-admin.json",
        {"server_name": "node.tail1234.ts.net", "registration_token": "t" * 64, "push": False},
    )
    assert MatrixHomeserver.start() == 0
    assert overlay.argv("tailscale", "serve")
    assert not overlay.issued and not (overlay.units / mh.TLS_SERVICE_UNIT).exists()


def test_the_overlay_path_refuses_without_socat_or_an_overlay_address(overlay, caplog):
    overlay.state["socat"] = False
    assert MatrixHomeserver.start() == 1
    assert "socat" in caplog.text
    overlay.state["socat"] = True
    overlay.state["address"] = None
    assert MatrixHomeserver.start() == 1
    assert "no address" in caplog.text


def test_matrix_homeserver_serve_on_overlay_refuses_when_the_ca_cannot_issue(
    overlay, monkeypatch, caplog
):
    from dreamference.chat.matrix_certificate_authority import MatrixCertificateAuthority

    monkeypatch.setattr(
        MatrixCertificateAuthority,
        "ensure_certificate",
        classmethod(lambda cls, label, names, renew_before_days=60: None),
    )
    assert MatrixHomeserver.serve_on_overlay(OVERLAY_NAME) is False
    assert "could not issue" in caplog.text
    assert not (overlay.units / mh.TLS_SERVICE_UNIT).exists()


def test_matrix_homeserver_serve_on_overlay_refuses_when_a_systemctl_step_fails(overlay, caplog):
    inner = overlay.run

    def run(argv, timeout=120, env=None):
        if argv[:1] == ["systemctl"]:
            overlay.runs.append(argv)
            return subprocess.CompletedProcess(argv, 1, "", "")
        return inner(argv, timeout, env)

    overlay.run = run
    assert MatrixHomeserver.serve_on_overlay(OVERLAY_NAME) is False
    assert "Could not start the TLS unit" in caplog.text
    assert (overlay.units / mh.TLS_SERVICE_UNIT).exists()


def test_stop_and_remove_take_the_overlay_unit_down_not_tailscale(overlay):
    assert MatrixHomeserver.start() == 0
    overlay.runs.clear()
    assert MatrixHomeserver.stop() == 0
    assert ["systemctl", "--user", "disable", "--now", mh.TLS_SERVICE_UNIT] in overlay.runs
    assert not overlay.argv("tailscale", "serve")
    assert MatrixHomeserver.remove(True) == 0
    assert not (overlay.units / mh.TLS_SERVICE_UNIT).exists()


def test_stop_reports_an_overlay_disable_error(overlay, capsys):
    assert MatrixHomeserver.start() == 0
    capsys.readouterr()
    inner = overlay.run

    def run(argv, timeout=120, env=None):
        if argv == ["systemctl", "--user", "disable", "--now", mh.TLS_SERVICE_UNIT]:
            return subprocess.CompletedProcess(argv, 1, "", "refused")
        return inner(argv, timeout, env)

    overlay.run = run
    assert MatrixHomeserver.stop() == 1
    out = capsys.readouterr().out
    assert mh.TLS_SERVICE_UNIT in out
    assert "The Matrix homeserver is stopped" not in out


@pytest.mark.parametrize(
    ("show_code", "show_output", "expected"),
    [
        (0, "LoadState=not-found\nActiveState=inactive\n", 0),
        (0, "LoadState=loaded\nActiveState=active\n", 1),
        (1, "", 1),
    ],
    ids=["confirmed-absent", "still-active", "manager-unavailable"],
)
def test_stop_succeeds_where_the_overlay_unit_was_never_written(
    overlay, capsys, show_code, show_output, expected
):
    assert MatrixHomeserver.start() == 0
    capsys.readouterr()
    (overlay.units / mh.TLS_SERVICE_UNIT).unlink()
    inner = overlay.run

    def run(argv, timeout=120, env=None):
        if argv == ["systemctl", "--user", "disable", "--now", mh.TLS_SERVICE_UNIT]:
            return subprocess.CompletedProcess(argv, 1, "", "unit file does not exist")
        if argv == [
            "systemctl",
            "--user",
            "show",
            "--property=LoadState,ActiveState",
            mh.TLS_SERVICE_UNIT,
        ]:
            return subprocess.CompletedProcess(argv, show_code, show_output, "")
        return inner(argv, timeout, env)

    overlay.run = run
    assert MatrixHomeserver.stop() == expected
    assert ("The Matrix homeserver is stopped" in capsys.readouterr().out) == (expected == 0)


def test_add_user_and_status_name_the_overlay_address(overlay, capsys):
    assert MatrixHomeserver.start() == 0
    capsys.readouterr()
    assert MatrixHomeserver.add_user("alice") == 0
    assert f"https://{OVERLAY_NAME}:{mh.TLS_PORT}" in capsys.readouterr().out
    assert MatrixHomeserver.status() == 0
    assert "Overlay:" in capsys.readouterr().out


def test_without_remote_access_the_overlay_name_is_none(monkeypatch):
    monkeypatch.setattr(
        "dreamference.remote.remote_settings.RemoteSettings.read", classmethod(lambda cls: None)
    )
    monkeypatch.setattr(
        "dreamference.node.node_identity.NodeIdentity.read", classmethod(lambda cls: "node-1")
    )
    assert MatrixHomeserver.overlay_name() is None


def test_network_tailscale_names_a_new_homeserver_for_the_tailnet_even_with_an_overlay(
    overlay, capsys
):
    assert MatrixHomeserver.start("tailscale") == 0
    assert overlay.argv("tailscale", "serve") and not overlay.issued
    assert "on Tailscale" in capsys.readouterr().out


def test_network_overlay_without_remote_access_says_so(overlay, monkeypatch, capsys):
    monkeypatch.setattr(MatrixHomeserver, "overlay_name", classmethod(lambda cls: None))
    assert MatrixHomeserver.start("overlay") == 1
    assert "no remote access" in capsys.readouterr().out
    assert not overlay.argv("docker", "run")


def test_an_existing_homeserver_cannot_switch_network_until_removed(overlay, capsys):
    assert MatrixHomeserver.start() == 0
    capsys.readouterr()
    assert MatrixHomeserver.start("tailscale") == 1
    assert "matrix remove" in capsys.readouterr().out
    assert MatrixHomeserver.start("overlay") == 0
    assert MatrixHomeserver.start() == 0


def test_the_default_start_says_which_network_it_chose(overlay, capsys):
    assert MatrixHomeserver.start() == 0
    assert "remote-access overlay" in capsys.readouterr().out


def test_matrix_homeserver_existing_name_refuses_a_network_its_name_contradicts(
    monkeypatch, capsys
):
    monkeypatch.setattr(MatrixHomeserver, "overlay_name", classmethod(lambda cls: OVERLAY_NAME))
    monkeypatch.setattr(
        MatrixHomeserver, "tailscale_name", classmethod(lambda cls: "node.tail1234.ts.net")
    )
    tailnet = {"server_name": "node.tail1234.ts.net"}
    assert MatrixHomeserver._existing_name(tailnet, mh.NETWORK_OVERLAY) is None
    assert "--network overlay" in capsys.readouterr().out
    on_overlay = {"server_name": OVERLAY_NAME}
    assert MatrixHomeserver._existing_name(on_overlay, mh.NETWORK_TAILSCALE) is None
    assert "--network tailscale" in capsys.readouterr().out
    assert MatrixHomeserver._existing_name(on_overlay, None) == OVERLAY_NAME
    assert MatrixHomeserver._existing_name(tailnet, mh.NETWORK_TAILSCALE) == "node.tail1234.ts.net"


def test_matrix_start_is_unchanged_on_single_and_primary_nodes(machine, capsys):
    """T2 (BRIDGES_ON_PRIMARY §8): missing file, advertise-only, and primary start unchanged."""
    from dreamference.node import NodeSettings

    assert not NodeSettings.path().exists()
    assert MatrixHomeserver.start() == 0
    assert capsys.readouterr().err == ""

    NodeSettings.save(advertise=True)
    assert MatrixHomeserver.start() == 0
    assert capsys.readouterr().err == ""

    NodeSettings.set_self_primary()
    assert MatrixHomeserver.start() == 0
    assert capsys.readouterr().err == ""


def test_matrix_start_refuses_on_secondary_and_writes_nothing(machine, monkeypatch, capsys):
    """T3 (BRIDGES_ON_PRIMARY §8): exits 2 with exact stderr sentence and bypasses logging/sandbox."""
    import dreamference.cli.dreamference_cli_controller as cli_mod
    from dreamference.cli import main
    from dreamference.node import NodeBrowser, NodeSettings
    from dreamference.vllm_server import SandboxPrerequisite

    pin = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"
    NodeSettings.set_pinned_primary(pin)
    monkeypatch.setattr(
        cli_mod,
        "setup_logging",
        lambda *_a, **_kw: pytest.fail("setup_logging must not run on secondary refusal"),
    )
    monkeypatch.setattr(
        SandboxPrerequisite,
        "gate",
        classmethod(lambda cls, *_a: pytest.fail("SandboxPrerequisite.gate must not run")),
    )

    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        classmethod(
            lambda cls, timeout=6: [
                {"node": pin, "name": "legacy-instance", "display-name": "Test Primary"}
            ]
        ),
    )
    assert MatrixHomeserver.start() == 2
    captured = capsys.readouterr()
    assert captured.out == ""
    assert (
        captured.err
        == "Phone bridges run only on the primary node, Test Primary; run `ragon-admin matrix start` there.\n"
    )

    assert MatrixHomeserver.start("tailscale") == 2
    captured = capsys.readouterr()
    assert captured.out == ""
    assert captured.err == (
        "Phone bridges run only on the primary node, Test Primary; "
        "run `ragon-admin matrix start --network tailscale` there.\n"
    )

    for option in ("--network=overlay", "--net=overlay"):
        with pytest.raises(SystemExit) as eq_exit:
            main(["--config", "example.toml", "matrix", "start", option])
        assert eq_exit.value.code == 2
        captured = capsys.readouterr()
        assert captured.out == ""
        assert captured.err == (
            "Phone bridges run only on the primary node, Test Primary; "
            f"run `ragon-admin matrix start {option}` there.\n"
        )

    monkeypatch.setattr(NodeBrowser, "browse", classmethod(lambda cls, timeout=6: []))
    monkeypatch.setattr("sys.argv", ["ragon-admin", "matrix", "start"])
    with pytest.raises(SystemExit) as exit_info:
        main()
    assert exit_info.value.code == 2
    captured = capsys.readouterr()
    assert captured.out == ""
    assert (
        captured.err
        == "Phone bridges run only on the primary node, node-7c1e0c7a; run `ragon-admin matrix start` there.\n"
    )

    assert machine.runs == []
    assert machine.http == []
    assert not pathlib.Path(MatrixHomeserver.chat_dir()).exists()
    assert not pathlib.Path(MatrixHomeserver.unit_dir()).exists()


def test_matrix_status_stop_and_remove_are_never_refused_on_secondary(machine, capsys):
    """T4 (BRIDGES_ON_PRIMARY §8): cleanup and status commands continue to run on a secondary."""
    from dreamference.node import NodeSettings

    NodeSettings.set_pinned_primary("7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001")
    assert MatrixHomeserver.status() == 0
    assert capsys.readouterr().err == ""
    assert MatrixHomeserver.stop() == 0
    assert capsys.readouterr().err == ""
    assert MatrixHomeserver.remove(confirmed=True) == 0
    assert capsys.readouterr().err == ""


# The lifecycle script restarts Docker twice within seconds on a disposable runner (#2567).
_SUDO = """#!/usr/bin/env bash
shift  # -n
echo "$*" >> "$CALLS"
case "$*" in
    "systemctl reset-failed "*) rm -f "$STATE" ;;
    "systemctl restart "*)
        echo . >> "$STATE"
        if (( $(wc -l < "$STATE") > 1 )) || [[ -n ${BROKEN:-} ]]; then
            echo "Job for docker.service failed." >&2
            exit 1
        fi ;;
    "systemctl status "*) echo "Active: failed (Result: start-limit-hit)"; exit 3 ;;
    "journalctl "*) echo "docker.service: Start request repeated too quickly." ;;
    *) exit 2 ;;
esac
"""


def _restart_docker_twice(tmp_path, **env):
    script = (
        pathlib.Path(__file__).resolve().parents[1] / "scripts/messenger_live/matrix_homeserver.sh"
    )
    text = script.read_text(encoding="utf-8")
    # The script's own restart steps, in their order, with the functions they need.
    restarts = re.findall(
        r"^(?:restart_docker|sudo -n systemctl restart docker\.service)$", text, re.M
    )
    functions = "".join(
        re.findall(r"^(?:fail\(\) .*\n|restart_docker\(\) \{\n(?:.*\n)*?\}\n)", text, re.M)
    )
    assert len(restarts) == 2
    sudo = tmp_path / "sudo"
    sudo.write_text(_SUDO, encoding="utf-8")
    sudo.chmod(0o755)
    env |= {
        "PATH": f"{tmp_path}:{os.environ['PATH']}",
        "CALLS": str(tmp_path / "calls"),
        "STATE": str(tmp_path / "starts"),
    }
    return subprocess.run(
        ["bash", "-c", f"set -euo pipefail\n{functions}" + "\n".join(restarts)],
        env=env,
        capture_output=True,
        text=True,
    )


@pytest.mark.skipif(os.name == "nt", reason="the lifecycle script runs on Linux")
def test_the_lifecycle_script_restarts_docker_past_its_start_limit(tmp_path):
    done = _restart_docker_twice(tmp_path)
    assert done.returncode == 0, done.stderr


@pytest.mark.skipif(os.name == "nt", reason="the lifecycle script runs on Linux")
def test_the_lifecycle_script_says_why_docker_did_not_start(tmp_path):
    done = _restart_docker_twice(tmp_path, BROKEN="1")
    assert done.returncode != 0
    for said in ("start-limit-hit", "repeated too quickly", "docker.service did not start again"):
        assert said in done.stderr


# Tracker #6329.
def test_remove_fails_and_keeps_admin_state_when_docker_volume_rm_fails(
    machine, monkeypatch, capsys
):
    assert MatrixHomeserver.start() == 0
    pathlib.Path(MatrixHomeserver._path("matrix-state.json")).write_text("{}", encoding="utf-8")
    capsys.readouterr()

    base_run = machine.run

    def fail_volume_rm(
        argv: list[str], timeout: int = 120, env: dict[str, str] | None = None
    ) -> subprocess.CompletedProcess:
        if argv[:3] == ["docker", "volume", "rm"]:
            machine.runs.append(argv)
            machine.environments.append(env)
            return subprocess.CompletedProcess(
                argv,
                1,
                "",
                f"Error response from daemon: remove {mh.MATRIX_VOLUME}: volume is in use",
            )
        return base_run(argv, timeout, env)

    monkeypatch.setattr(
        MatrixHomeserver,
        "_run",
        classmethod(lambda cls, argv, timeout=120, env=None: fail_volume_rm(argv, timeout, env)),
    )

    rc = MatrixHomeserver.remove(True)
    out = capsys.readouterr().out
    admin_kept = pathlib.Path(MatrixHomeserver._path("matrix-admin.json")).is_file()
    config_kept = pathlib.Path(MatrixHomeserver._path("matrix.json")).is_file()
    state_kept = pathlib.Path(MatrixHomeserver._path("matrix-state.json")).is_file()
    assert rc == 1, f"expected remove() to fail when docker volume rm failed (rc={rc}, out={out!r})"
    assert "are deleted" not in out
    assert admin_kept and config_kept and state_kept


@pytest.mark.parametrize(
    ("said", "code"),
    [
        ("Cannot connect to the Docker daemon", 1),
        ("Error response from daemon: No such container", 0),
    ],
)
def test_stop_says_stopped_only_when_docker_stopped_it_or_there_is_no_container(
    machine, monkeypatch, capsys, said, code
):
    base_run = machine.run

    def run(argv, timeout=120, env=None):
        if argv[:2] == ["docker", "stop"]:
            return subprocess.CompletedProcess(argv, 1, "", said)
        return base_run(argv, timeout, env)

    monkeypatch.setattr(machine, "run", run)
    monkeypatch.setattr(
        MatrixHomeserver, "_run", classmethod(lambda cls, argv, timeout=120, env=None: run(argv))
    )

    assert MatrixHomeserver.stop() == code
    assert ("are kept" in capsys.readouterr().out) == (code == 0)
