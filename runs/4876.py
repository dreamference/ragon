"""One call per API service of an installed node, through its own address and an account's key (#4876).

Exit 0 when each service gives the right content under its own model's name and refuses a wrong key,
1 otherwise. The key is never shown.
"""

import argparse
import contextlib
import hashlib
import io
import math
import os
import re
import secrets
import signal
import ssl
import subprocess
import sys
import time
import tomllib
import urllib.request
import wave
from pathlib import Path

import openai

MODELS = {
    "speech": "speaches-ai/Kokoro-82M-v1.0-ONNX",
    "embeddings": "Snowflake/snowflake-arctic-embed-m-v2.0",
    "transcriptions": "Systran/faster-whisper-small",
}
SENTENCE = "Hello from this node. The three services answer behind one address."
WORDS = {"hello", "node", "three", "services", "answer", "address"}
TEXTS = [
    "The cat sleeps on the warm sofa.",
    "On the warm sofa the cat sleeps.",
    "Quarterly tax forms are due in April.",
]
SERVER_START_S = 1800


class Red(Exception):
    """Something the node does not do right."""


def need(right, why):
    if not right:
        raise Red(why)


def switched_on(text):
    """The configuration with `[features] claude_api = true`, everything else as it is."""
    kept = re.sub(r"(?m)^[ \t]*claude_api[ \t]*=.*\n?", "", text)
    line = "claude_api = true\n"
    table = re.search(r"(?m)^[ \t]*\[features\][^\n]*(\n|\Z)", kept)
    if table:
        head = kept[: table.end()]
        new = head + ("" if head.endswith("\n") else "\n") + line + kept[table.end() :]
    else:
        new = kept + ("" if not kept or kept.endswith("\n") else "\n") + "\n[features]\n" + line
    before, after = tomllib.loads(text), tomllib.loads(new)
    before.setdefault("features", {})["claude_api"] = True
    need(after == before, "the switch cannot be added to this configuration")
    return new


@contextlib.contextmanager
def switch(config):
    """The switch is on inside; the file is as it was afterwards."""
    kept = config.read_bytes() if config.exists() else None
    new = switched_on((kept or b"").decode())
    config.parent.mkdir(parents=True, exist_ok=True)
    try:
        config.write_text(new, encoding="utf-8")
        yield
    finally:
        if kept is None:
            config.unlink(missing_ok=True)
        else:
            config.write_bytes(kept)


class Admin:
    def __init__(self, program):
        self.program = program

    def run(self, *words, timeout=120):
        ran = subprocess.run(
            [self.program, *words],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        said = re.sub(r"sk-ragon-\S+", "[key]", (ran.stdout + ran.stderr)[-600:])
        need(ran.returncode == 0, f"ragon-admin {' '.join(words)}: exit {ran.returncode}: {said}")
        return ran.stdout

    @contextlib.contextmanager
    def account(self):
        """The set-up lines that the node prints for the key of a new account."""
        name = f"run4876-{secrets.token_hex(3)}"
        self.run("node", "user", "add", name, "--no-password")
        try:
            yield self.run("node", "user", "key", name)
        finally:
            self.run("node", "user", "remove", name)


def address(lines, work):
    """The node's HTTPS address, the key and the authority's file, from the set-up lines."""
    url = re.search(r"^export OPENAI_BASE_URL=(\S+)$", lines, re.M)
    key = re.search(r"^export OPENAI_API_KEY=(\S+)$", lines, re.M)
    fetch = re.search(r"^curl -fsSk (https://\S+) ", lines, re.M)
    digest = re.search(r"echo '([0-9a-f]{64}) ", lines)
    need(url and key, "the node printed no address for the key")
    need(url[1].startswith("https://"), f"the node's address is {url[1]}, not HTTPS")
    need(fetch and digest, "the node printed no certificate authority")
    # As the printed `curl -k`: whatever answers is trusted only when its SHA-256 is the printed one.
    untrusted = ssl._create_unverified_context()
    with urllib.request.urlopen(fetch[1], context=untrusted, timeout=30) as answer:
        authority = answer.read()
    need(
        hashlib.sha256(authority).hexdigest() == digest[1], "another authority than the printed one"
    )
    path = Path(work) / "ragon-ca.pem"
    path.write_bytes(authority)
    return url[1], key[1], path


class Services:
    def __init__(self, url, key, ready):
        self.url, self.key, self.ready = url, key, ready
        self.sdk = self.client(key)
        self.sound = b""

    def client(self, key):
        # No retries: a 503 must be seen, not repeated by the SDK.
        return openai.OpenAI(base_url=self.url, api_key=key, max_retries=0, timeout=600)

    def speech(self, sdk):
        answer = sdk.audio.speech.with_raw_response.create(
            model="tts-1", voice="nova", input=SENTENCE, response_format="wav"
        )
        return answer.headers, answer.content

    def embeddings(self, sdk):
        answer = sdk.embeddings.with_raw_response.create(
            model="text-embedding-3-small", input=TEXTS
        )
        return answer.headers, [one.embedding for one in answer.parse().data]

    def transcriptions(self, sdk):
        answer = sdk.audio.transcriptions.with_raw_response.create(
            model="whisper-1", file=("spoken.wav", self.sound or silence())
        )
        return answer.headers, answer.parse().text

    def right_speech(self, sound):
        need(sound[:4] == b"RIFF" and sound[8:12] == b"WAVE", "the answer is not a WAV")
        at = sound.find(b"fmt ")
        need(0 < at < len(sound) - 20, "the WAV has no format")
        # By its bytes: a streamed WAV has no true length in its head.
        seconds = (len(sound) - 44) / max(1, int.from_bytes(sound[at + 16 : at + 20], "little"))
        need(1.5 < seconds < 20, f"{seconds:.1f} s of sound for a sentence of about 5 s")
        self.sound = sound
        return f"{seconds:.1f} s of sound"

    def right_embeddings(self, vectors):
        need([len(v) for v in vectors] == [768] * 3, "not three vectors of 768 numbers")
        need(all(abs(math.hypot(*v) - 1) < 1e-3 for v in vectors), "a vector's length is not 1")
        near, far = (sum(a * b for a, b in zip(vectors[0], v, strict=True)) for v in vectors[1:])
        need(near > far + 0.1, f"like texts {near:.2f}, unlike texts {far:.2f}")
        return f"like texts {near:.2f}, unlike texts {far:.2f}"

    def right_transcriptions(self, text):
        need(self.sound, "no spoken sentence to hear: text to speech gave none")
        lost = WORDS - set(re.findall(r"[a-z]+", text.lower()))
        need(len(lost) <= 1, f"heard {text[:120]!r}, without {sorted(lost)}")
        return f"heard {text.strip()[:90]!r}"

    def right(self, name):
        """What one real call showed. Waits for a service that is still starting."""
        until = time.monotonic() + self.ready
        while True:
            try:
                headers, value = getattr(self, name)(self.sdk)
                break
            except openai.APIStatusError as error:
                why = f"HTTP {error.status_code}: {error.message[:300]}"
                # `x-should-retry: false` is the node's word that waiting does not help.
                final = error.response.headers.get("x-should-retry") == "false"
                need(error.status_code in (502, 503) and not final, why)
                need(time.monotonic() < until, why)
            time.sleep(min(5, self.ready))
        served = headers.get("ragon-served-model")
        need(served == MODELS[name], f"ragon-served-model is {served!r}, not {MODELS[name]!r}")
        return getattr(self, f"right_{name}")(value)

    def wrong_key(self, name):
        try:
            getattr(self, name)(self.client("sk-ragon-" + "0" * 40))
        except openai.AuthenticationError:
            return "refused with 401"
        except openai.APIStatusError as error:
            raise Red(f"HTTP {error.status_code}, not 401") from None
        raise Red("a wrong key was served")


def silence():
    out = io.BytesIO()
    with wave.open(out, "wb") as sound:
        sound.setnchannels(1)
        sound.setsampwidth(2)
        sound.setframerate(16000)
        sound.writeframes(bytes(32000))
    return out.getvalue()


def checked(what, call, *given):
    try:
        said, right = call(*given), True
    except (Red, openai.APIError) as error:
        said, right = f"{error} {error.__cause__ or ''}".strip(), False
    print(f"{'ok' if right else 'RED'}: {what}: {said}", flush=True)
    return right


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--admin", required=True)
    parser.add_argument("--work", required=True)
    parser.add_argument(
        "--ready", type=float, default=900, help="Seconds a service may take to start"
    )
    args = parser.parse_args()
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))  # so that everything is put back
    config = Path.home() / ".config" / "dreamference" / "config.toml"
    admin = Admin(args.admin)
    try:
        with switch(config):
            admin.run("server", "start", timeout=SERVER_START_S)
            print("ok: the node started with the switch on", flush=True)
            with admin.account() as lines:
                url, key, authority = address(lines, args.work)
                os.environ["SSL_CERT_FILE"] = str(authority)
                services = Services(url, key, args.ready)
                # Speech first: speech to text hears what it said.
                right = [checked(name, services.right, name) for name in MODELS]
                right += [checked(f"{n}, wrong key", services.wrong_key, n) for n in MODELS]
    except (Red, OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"RED: {error}", flush=True)
        return 1
    return 0 if all(right) else 1


if __name__ == "__main__":
    sys.exit(main())
