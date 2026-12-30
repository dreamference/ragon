"""The cases of runs/5660.sh: a first sign-in through the app server is stored.

Usage: 5660.py RAGON EVIDENCE_DIR

Speaks to the kit's own `ragon app-server` as the app and the editor do, against the stand-in
primaries of runs/5076.py. A case prints `ok` or `FAIL` with its first failing check.
"""

import importlib.util
import json
import queue
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("stand_ins", Path(__file__).with_name("5076.py"))
stand_ins = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(stand_ins)
check, Failed = stand_ins.check, stand_ins.Failed


class Gate(stand_ins.Gate):
    """A stand-in primary with the company's one-time code, which is confirmed at once."""

    def answer(self, side, path, body):
        if path == "/api/accounts/deviceauth/usercode":
            side.reply(200, {"device_auth_id": "d", "user_code": "ABCD-1234", "interval": "0"})
        elif path == "/api/accounts/deviceauth/token":
            code = {"authorization_code": "c", "code_challenge": "h", "code_verifier": "v"}
            side.reply(200, code)
        elif path == "/backend-api/wham/accounts/check":
            # As the product's own gate answers it: `account/read` looks its account up here.
            free = {"workspace_backend_origin": "NO_CONSTRAINT"}
            free |= {"account_routing_override": "NO_CONSTRAINT", "id": f"uid-{self.primary}"}
            side.reply(200, {"accounts": [free]})
        elif path == "/oauth/token" and b"authorization_code" in body:
            super().answer(side, path, self.password.encode())
        else:
            super().answer(side, path, body)


class App:
    """`ragon app-server` on its own input and output."""

    def __init__(self, client, gate):
        self.client, self.gate, self.asked = client, gate, 0
        trusted = {stand_ins.FINGERPRINT_ENV: gate.authority.fingerprint}
        self.errors = tempfile.TemporaryFile()  # noqa: SIM115 - open as long as the process
        self.process = subprocess.Popen(
            [client.ragon, "app-server"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.errors,
            env=client.environment(gate, trusted),
            cwd=client.home,
        )
        self.lines = queue.Queue()
        threading.Thread(target=self.read, daemon=True).start()

    def __enter__(self):
        about = {"name": "ragon_run", "title": None, "version": "0"}
        self.ask("initialize", clientInfo=about, capabilities={"experimentalApi": True})
        self.send({"method": "initialized"})
        return self

    def __exit__(self, *failure):
        self.process.kill()
        self.process.wait()
        self.errors.seek(0)
        told = self.errors.read().decode("utf-8", "replace")
        self.errors.close()
        self.client.note(self.gate, ["app-server"], self.process.returncode, told)

    def read(self):
        for line in self.process.stdout:
            try:
                self.lines.put(json.loads(line))
            except ValueError:
                self.client.log.append(f"not a message: {line[:200]!r}")
        self.lines.put(None)

    def send(self, message):
        self.process.stdin.write(json.dumps(message).encode() + b"\n")
        self.process.stdin.flush()

    def wait(self, wanted, what):
        end = time.monotonic() + stand_ins.LIMIT_S
        while True:
            try:
                message = self.lines.get(timeout=max(0.01, end - time.monotonic()))
            except queue.Empty:
                raise Failed(f"no answer to {what}") from None
            check(message is not None, f"the app server ended before it answered {what}")
            if wanted(message):
                return message

    def ask(self, method, **params):
        """The answer and the error, one of which is None."""
        self.asked += 1
        number = self.asked
        self.send({"id": number, "method": method, "params": params})
        reply = self.wait(lambda m: m.get("id") == number and "method" not in m, method)
        error = (reply.get("error") or {}).get("message")
        self.client.log.append(f"{method} {params.get('type', '')} -> {error or 'ok'}")
        return reply.get("result"), error

    def by_code(self):
        """Signs in by one-time code; the error, or None."""
        begun, error = self.ask("account/login/start", type="chatgptDeviceCode")
        if error:
            return error
        done = self.wait(
            lambda m: (
                m.get("method") == "account/login/completed"
                and m["params"].get("loginId") == begun["loginId"]
            ),
            "the one-time code",
        )["params"]
        self.client.log.append(f"one-time code -> {done.get('error') or 'ok'}")
        return None if done["success"] else done.get("error") or "no reason given"

    def by_key(self, key):
        return self.ask("account/login/start", type="apiKey", apiKey=key)[1]

    def account(self):
        answer, error = self.ask("account/read", refreshToken=False)
        check(error is None, f"account/read failed: {error}")
        return (answer["account"] or {}).get("type")


def by_code(client, folder):
    """a first sign-in by one-time code is stored, and the next start has it"""
    gate = Gate(folder, "alpha")
    with App(client, gate) as app:
        check(app.account() is None, "the app did not start signed out")
        error = app.by_code()
        check(error is None, f"the sign-in failed: {error}")
        check(app.account() == "chatgpt", "the app is not signed in")
    stand_ins.is_plain(client.credential(), gate)
    check(gate.primary.encode() in (client.file("primary.json") or b""), "no primary is recorded")
    with App(client, gate) as app:
        check(app.account() == "chatgpt", "the next start is signed out")


def by_key(client, folder):
    """a first sign-in by API key is stored, and the next start has it"""
    gate = Gate(folder, "alpha")
    with App(client, gate) as app:
        check(app.account() is None, "the app did not start signed out")
        error = app.by_key(gate.key)
        check(error is None, f"the sign-in failed: {error}")
        check(app.account() == "apiKey", "the app is not signed in")
    check(client.credential().get("OPENAI_API_KEY") == gate.key, "the key is not stored")
    with App(client, gate) as app:
        check(app.account() == "apiKey", "the next start is signed out")


def refused_key(client, folder):
    """a key that the primary does not know is refused, in words, and nothing is stored"""
    gate = Gate(folder, "alpha")
    with App(client, gate) as app:
        check(app.account() is None, "the app did not start signed out")
        before = client.store()
        error = app.by_key(f"{gate.key}x")
        check(gate.asked("GET /ragon/v1/users/me"), "the primary was not asked about the key")
        check(error, "the key was accepted")
        check("did not accept this key (401)" in error, f"the refusal does not say why: {error}")
        check(app.account() is None, "the app is signed in")
        check(before[0] is None and client.store() == before, "something is stored")
        error = app.by_key(gate.key)
        check(error is None, f"the right key failed afterwards: {error}")
    check(client.credential().get("OPENAI_API_KEY") == gate.key, "the right key is not stored")


def same_key(client, folder):
    """the stored key entered again is refused once the primary does not know it"""
    gate = Gate(folder, "alpha")
    key, me = gate.key, "GET /ragon/v1/users/me"
    with App(client, gate) as app:
        error = app.by_key(key)
        check(error is None, f"the first sign-in failed: {error}")
        before = client.store()
        gate.key = f"{key}-new"
        earlier = len(gate.asked(me))
        error = app.by_key(key)
        check(len(gate.asked(me)) == earlier + 1, "the primary was not asked once about the key")
        check(error, "the key was accepted")
        check("did not accept this key (401)" in error, f"the refusal does not say why: {error}")
        check(client.store() == before, "the stored sign-in was changed")
        gate.server.shutdown()
        gate.server.server_close()
        error = app.by_key(key)
        check("did not answer" in (error or ""), f"with the primary away: {error or 'accepted'}")
        check(client.store() == before, "the stored sign-in was changed with the primary away")


def of_another(client, folder):
    """an answer that names another primary is refused, in words, and nothing is stored"""
    gate = Gate(folder, "alpha", claim="beta")
    with App(client, gate) as app:
        check(app.account() is None, "the app did not start signed out")
        # The start alone records which primary was confirmed.
        before = client.store()
        error = app.by_code()
        check(gate.asked("POST /oauth/token"), "no sign-in was tried")
        check(error, "the sign-in was accepted")
        check(app.account() is None, "the app is signed in")
    check(before[0] is None and client.store() == before, "something is stored")


def newer(client, folder):
    """an app that was open does not write over a newer sign-in"""
    gate = Gate(folder, "alpha")
    with App(client, gate) as app:
        check(app.account() is None, "the app did not start signed out")
        check(client.store_key(gate) == 0, "set-up: the key was not stored")
        before = client.store()
        check(app.by_code(), "the sign-in was accepted")
        check(client.store() == before, "the newer sign-in was changed")


def after_sign_out(client, folder):
    """after a sign-out elsewhere, the open app signs in anew and that is stored"""
    gate = Gate(folder, "alpha")
    with App(client, gate) as app:
        error = app.by_code()
        check(error is None, f"the first sign-in failed: {error}")
        code, _ = client.run(gate, "logout")
        check(code == 0 and client.file("auth.json") is None, "set-up: not signed out")
        error = app.by_key(gate.key)
        check(error is None, f"the next sign-in failed: {error}")
        check(app.account() == "apiKey", "the app is not signed in with the key")
    check(client.credential().get("OPENAI_API_KEY") == gate.key, "the key is not stored")


def run_case(ragon, evidence, case):
    log = []
    with tempfile.TemporaryDirectory(prefix="ragon-5660-", ignore_cleanup_errors=True) as folder:
        try:
            case(stand_ins.Client(ragon, folder, log), folder)
            verdict, why = "ok", ""
        except Failed as failed:
            verdict, why = "FAIL", f": {failed}"
        except Exception as error:  # noqa: BLE001 - one broken case must not hide the others
            verdict, why = "FAIL", f": the case broke: {error!r}"
    Path(evidence, f"{case.__name__}.log").write_text("\n".join(log), encoding="utf-8")
    print(f"{verdict}: {case.__doc__}{why}", flush=True)
    return verdict == "ok"


def main():
    ragon, evidence = sys.argv[1:]
    cases = [by_code, by_key, refused_key, same_key, of_another, newer, after_sign_out]
    passed = [run_case(ragon, evidence, case) for case in cases]
    print(f"{sum(passed)} of {len(passed)} cases passed")
    return 0 if all(passed) else 1


if __name__ == "__main__":
    sys.exit(main())
