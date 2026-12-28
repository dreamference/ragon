"""The built Matrix bridge against a real homeserver (Synapse) with separate accounts (tracker #1285).

`runs/1285.sh` starts it: 1285.py FIXTURE EVIDENCE, the build in RAGON_MESSENGER_BIN. Only the model
is a stand-in, on loopback. Each check waits for one of two events, the fault or the right behaviour,
so a check in which neither happens fails too.
"""

import hashlib
import hmac
import json
import os
import pty
import secrets
import shutil
import socket
import subprocess
import sys
import threading
import time
from contextlib import ExitStack
from pathlib import Path
from urllib.parse import quote

import requests

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "tests"))
import test_messenger_round_trip as trip  # noqa: E402

SERVER = "example.test"
BOT = f"@bot:{SERVER}"
HOLD = "please-hold-this-answer"
held, release = threading.Event(), threading.Event()


class Model(trip.MessengerEndpoint):
    """The round trip's stand-in model, which holds the answer to a message that says so."""

    def read_body(self):
        body = super().read_body()
        if HOLD in json.dumps(body) and not release.is_set():
            held.set()
            release.wait(60)
        return body


class Person:
    """A signed-in account on the homeserver."""

    def __init__(self, base: str, secret: str, name: str):
        self.base, self.id = base, f"@{name}:{SERVER}"
        self.http = requests.Session()
        url = f"{base}/_synapse/admin/v1/register"
        nonce = self.http.get(url, timeout=10).json()["nonce"]
        password = secrets.token_hex(8)
        words = "\0".join([nonce, name, password, "notadmin"]).encode()
        mac = hmac.new(secret.encode(), words, hashlib.sha1).hexdigest()
        body = {"nonce": nonce, "username": name, "password": password, "admin": False, "mac": mac}
        answer = self.http.post(url, json=body, timeout=10)
        answer.raise_for_status()
        self.token = answer.json()["access_token"]
        self.http.headers["Authorization"] = f"Bearer {self.token}"

    def call(self, method: str, path: str, body: dict | None = None) -> dict:
        url = f"{self.base}/_matrix/client/v3/{path}"
        answer = self.http.request(method, url, json=body, timeout=20)
        assert answer.ok, f"{method} {path}: {answer.status_code} {answer.text}"
        return answer.json()

    def room(self, *invited: str, history: str = "shared") -> str:
        """Opens a room; `history`: who can read what was said before they came."""
        setting = {"type": "m.room.history_visibility", "state_key": ""}
        setting["content"] = {"history_visibility": history}
        body = {"preset": "private_chat", "invite": list(invited), "initial_state": [setting]}
        return self.call("POST", "createRoom", body)["room_id"]

    def say(self, room: str, text: str, mention: bool = False) -> None:
        content = {"msgtype": "m.text", "body": f"{BOT}: {text}" if mention else text}
        if mention:
            content["m.mentions"] = {"user_ids": [BOT]}
        path = f"rooms/{quote(room)}/send/m.room.message/{secrets.token_hex(8)}"
        self.call("PUT", path, content)

    def invite(self, room: str, user: str) -> None:
        self.call("POST", f"rooms/{quote(room)}/invite", {"user_id": user})

    def join(self, room: str) -> None:
        self.call("POST", f"join/{quote(room)}", {})

    def heard(self, room: str, kind: str = "m.text") -> list[str]:
        """What the bot said in the room, as this person's client shows it."""
        events = self.call("GET", f"rooms/{quote(room)}/messages?dir=b&limit=100")["chunk"]
        said = [
            e["content"] for e in events if e["sender"] == BOT and e["type"] == "m.room.message"
        ]
        return [content["body"] for content in said if content.get("msgtype") == kind]

    def bot_is(self, room: str) -> str | None:
        state = self.call("GET", f"rooms/{quote(room)}/state")
        found = [
            e["content"] for e in state if (e["type"], e["state_key"]) == ("m.room.member", BOT)
        ]
        return found[0]["membership"] if found else None


def until(seconds: float, **outcomes) -> str:
    """The name of the first outcome that holds; an error when none does in time."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        for name, holds in outcomes.items():
            if holds():
                return name
        time.sleep(0.2)
    raise AssertionError(f"none of {list(outcomes)} after {seconds} s")


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def start_homeserver(stack: ExitStack, folder: Path, evidence: Path) -> tuple[str, str]:
    folder.mkdir()
    port, secret = free_port(), secrets.token_hex(16)
    often = {"per_second": 1000, "burst_count": 1000}
    log = evidence / "homeserver.log"
    config = {
        "server_name": SERVER,
        "listeners": [
            {
                "port": port,
                "type": "http",
                "bind_addresses": ["127.0.0.1"],
                "resources": [{"names": ["client"]}],
            }
        ],
        "database": {"name": "sqlite3", "args": {"database": str(folder / "homeserver.db")}},
        "media_store_path": str(folder / "media"),
        "signing_key_path": str(folder / "signing.key"),
        "pid_file": str(folder / "homeserver.pid"),
        "registration_shared_secret": secret,
        "macaroon_secret_key": secrets.token_hex(16),
        "form_secret": secrets.token_hex(16),
        "report_stats": False,
        "trusted_key_servers": [],
        "federation_domain_whitelist": [],
        "rc_message": often,
        "rc_registration": often,
        "rc_joins": {"local": often, "remote": often},
        "rc_invites": {"per_room": often, "per_user": often, "per_issuer": often},
    }
    path = folder / "homeserver.yaml"
    path.write_text(json.dumps(config))  # JSON is YAML
    command = [sys.executable, "-m", "synapse.app.homeserver", "-c", str(path)]
    subprocess.run([*command, "--generate-keys"], cwd=folder, check=True)
    out = stack.enter_context(log.open("w"))
    process = subprocess.Popen(command, cwd=folder, stdout=out, stderr=out)

    def stop():
        process.terminate()
        try:
            process.wait(10)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(10)

    stack.callback(stop)
    base = f"http://127.0.0.1:{port}"

    def up() -> bool:
        assert process.poll() is None, f"the homeserver ended: {log.read_text()[-1500:]}"
        try:
            return requests.get(f"{base}/_matrix/client/versions", timeout=2).ok
        except requests.ConnectionError:
            return False

    until(40, up=up)
    return base, secret


def at_a_terminal(command: list, env: dict, answer: str) -> tuple[int, str]:
    """Runs a command with a terminal as its input and types `answer`; returns its code and output."""
    ours, theirs = pty.openpty()
    try:
        os.write(ours, f"{answer}\n".encode())
        done = subprocess.run(
            command,
            env=env,
            stdin=theirs,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=30,
            check=False,
        )
    finally:
        os.close(ours)
        os.close(theirs)
    return done.returncode, done.stdout.strip()


def main(fixture: Path, evidence: Path) -> int:
    failed = []

    def check(point: str, good: bool, seen: str) -> None:
        print(f"{'ok  ' if good else 'FAIL'} {point}: {seen}", flush=True)
        if not good:
            failed.append(point)

    trip.MessengerEndpoint = Model
    home = fixture / "home"
    chat = home / ".ragon" / "chat"
    chat.mkdir(parents=True)
    binary = fixture / "ragon"
    shutil.copy2(Path(os.environ["RAGON_MESSENGER_BIN"]).resolve(strict=True), binary)
    config = home / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True)

    def groups(on: bool) -> None:
        value = "true" if on else "false"
        config.write_text(
            f"[features]\nmessenger_groups = {value}\n[chat]\nmatrix_groups = {value}\n"
        )

    with ExitStack() as stack:
        base, secret = start_homeserver(stack, fixture / "homeserver", evidence)
        bot, alice, bob, carol, mallory = (
            Person(base, secret, name) for name in ("bot", "alice", "bob", "carol", "mallory")
        )
        model, port = stack.enter_context(trip.endpoint(slow=False))
        url = f"http://localhost:{model.server_port}"
        allowed = [alice.id, bob.id, carol.id]
        account = {"homeserver": base, "server_name": SERVER, "user_id": BOT}
        account |= {"access_token": bot.token, "allowed": allowed}
        (chat / "matrix.json").write_text(json.dumps(account))
        groups(True)
        runtime = fixture / "run"
        runtime.mkdir(mode=0o700)
        env = {
            "PATH": os.defpath,
            "HOME": str(home),
            "CODEX_HOME": str(home / ".ragon"),
            "XDG_RUNTIME_DIR": str(runtime),
            "DREAMFERENCE_VLLM_HOST": url,
            "DREAMFERENCE_CONFIG_PATH": str(config),
            "DREAMFERENCE_RAGON_AIRGAPPED": "on",
            "DREAMFERENCE_RAGON_GMAIL": "false",
        }
        stack.callback(release.set)

        def model_saw(text: str) -> bool:
            return any(text in json.dumps(body) for body in list(model.requests))

        def answered(person: Person, room: str, text: str) -> None:
            """The control of each check: an ordinary message there is read and answered."""
            before = len(person.heard(room))
            person.say(room, text)
            until(40, answer=lambda: len(person.heard(room)) > before)
            assert model_saw(text), text

        web = stack.enter_context(
            trip.foreground(binary, ["web", "serve", "--port", str(port)], home, env)
        )
        trip.wait_for_web(web, home / ".ragon" / "web")
        log = home / "chat.log"
        with trip.foreground(binary, ["chat", "serve"], home, env):
            state = chat / "matrix-state.json"

            def opened() -> dict:
                return json.loads(state.read_text()).get("rooms", {}) if state.exists() else {}

            until(40, rooms=lambda: set(allowed) <= set(opened()))
            rooms = opened()
            for person in (alice, bob):
                person.join(rooms[person.id])
                answered(person, rooms[person.id], f"hello from {person.id}")

            # 1. Somebody is invited to a direct chat and has not joined.
            room = rooms[alice.id]
            alice.invite(room, mallory.id)
            alice.say(room, "secret-while-invited")
            seen = until(
                40,
                read=lambda: model_saw("secret-while-invited"),
                left=lambda: alice.bot_is(room) == "leave",
            )
            check("a message is not read while somebody else is invited", seen == "left", seen)

            # 2. Somebody is invited while the private answer is being written.
            room = rooms[bob.id]
            before = len(bob.heard(room))
            bob.say(room, HOLD)
            until(40, held=held.is_set)
            bob.invite(room, mallory.id)
            release.set()
            seen = until(
                40,
                delivered=lambda: len(bob.heard(room)) > before,
                # Why depends on whether the bot has left the room already.
                withheld=lambda: "Matrix refused an answer" in log.read_text(),
            )
            check(
                "a private answer under way is not sent once somebody is invited",
                seen == "withheld",
                seen,
            )

            # 6. `group allow` at a terminal asks for the typed yes.
            team = carol.room()
            allow = [binary, "chat", "matrix", "group", "allow", team]
            code, said = at_a_terminal(allow, env, "no")
            check(
                "`group allow` at a terminal without the typed yes is refused",
                code != 0,
                f"exit {code}, {said!r}",
            )
            if code != 0:
                code, said = at_a_terminal(allow, env, "yes")
                check(
                    "`group allow` with the typed yes allows the room",
                    code == 0,
                    f"exit {code}, {said!r}",
                )

            # Only a named member's mention is a question.
            named = [binary, "chat", "matrix", "group", "members", "add", team, carol.id]
            subprocess.run(named, env=env, stdin=subprocess.DEVNULL, check=True, timeout=30)

            # 5. A mention from before the bot joined.
            carol.say(team, "mention-before-joining", mention=True)
            carol.invite(team, mallory.id)
            mallory.join(team)
            carol.invite(team, BOT)
            until(40, joined=lambda: carol.bot_is(team) == "join")
            carol.say(team, "mention-after-joining", mention=True)
            until(40, read=lambda: model_saw("mention-after-joining"))
            until(40, answer=lambda: carol.heard(team))
            early = model_saw("mention-before-joining")
            check(
                "a mention from before the bot joined is not answered",
                not early,
                "read" if early else "not read",
            )

            # 4. A room used as a direct chat cannot become a group.
            own = carol.room(BOT, history="invited")
            until(40, joined=lambda: carol.bot_is(own) == "join")
            answered(carol, own, "hello from my own room")
            code, said = at_a_terminal([*allow[:-1], own], env, "yes")
            refused = code != 0 and "direct chat" in said
            check(
                "a room used as a direct chat cannot be allowed as a group",
                refused,
                f"exit {code}, {said!r}",
            )

            # A group nobody allowed, for the check below: the bot stays and says how to allow it.
            crowd = carol.room(mallory.id)
            mallory.join(crowd)
            carol.invite(crowd, BOT)
            until(40, joined=lambda: carol.bot_is(crowd) == "join")
            carol.say(crowd, "who are you", mention=True)
            until(40, told=lambda: carol.heard(crowd, "m.notice"))

        # 3. Groups are turned off: the owner's words in that room are no private message.
        shutil.copy2(log, evidence / "chat-groups-on.log")
        groups(False)
        with trip.foreground(binary, ["chat", "serve"], home, env):
            carol.join(rooms[carol.id])
            answered(carol, rooms[carol.id], "hello after the restart")
            carol.say(crowd, "secret-in-the-former-group")
            seen = until(
                40,
                read=lambda: model_saw("secret-in-the-former-group"),
                left=lambda: carol.bot_is(crowd) == "leave",
            )
            check("with groups turned off a group room is left, not read", seen == "left", seen)
        shutil.copy2(log, evidence / "chat-groups-off.log")
    print(f"{len(failed)} of 7 checks failed")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main(Path(sys.argv[1]), Path(sys.argv[2])))
