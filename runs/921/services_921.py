#!/usr/bin/env python3
"""#921 on a Linux node: embeddings, speech to text and text to speech behind one address and key.

    RAGON_API_KEY=... services_921.py --url URL --ca FILE --switch "COMMAND" --out FILE [--only STEP,...]

COMMAND is run with `on` or `off` added; it sets `[features] claude_api` and starts or removes the
services as the node does. The calls are made with the released OpenAI Python SDK. Steps, in order:

  off    switch off: each route answers without any mark of the services; their two containers are gone
  on     switch on: one real call per service gives the right content and names the node's own model;
         a wrong key is refused
  down   each service stopped in turn: 503 service_unavailable that names it; the other two answer
  memory text to speech reads one text of 4,000 characters: its container's peak stays under 2 GiB
  back   switch off again: as `off`

Exit codes: 0 every check is right, 1 a check is red, 2 the run could not start. The key is taken from
the environment only and never shown: every line and the report pass through `clean`.
"""

import argparse
import concurrent.futures
import io
import json
import math
import os
import re
import shlex
import struct
import subprocess
import sys
import time
import wave
from datetime import UTC, datetime

import openai

MIB = 2**20
CAP_MIB = 2048
READY_S = 900  # the first start fetches the speech model
LONG = 4000
SENTENCE = "Hello from this node. The three services answer behind one address."
WORDS = ("hello", "node", "three", "services", "answer", "address")
# name: route's words in the refusal, its container, its model, the command its refusal names
SERVICES = {
    "embeddings": (
        "embedding",
        "dreamference-embeddings",
        "Snowflake/snowflake-arctic-embed-m-v2.0",
        "ragon-admin server start",
    ),
    "transcriptions": (
        "speech-to-text",
        "dreamference-stt",
        "Systran/faster-whisper-small",
        "ragon-admin voice start",
    ),
    "speech": (
        "text-to-speech",
        "dreamference-tts",
        "speaches-ai/Kokoro-82M-v1.0-ONNX",
        "ragon-admin server start",
    ),
}
SWITCHED = ("embeddings", "speech")  # the two that the switch starts and removes
STEPS = ("off", "on", "down", "memory", "back")
KEY = os.environ.pop("RAGON_API_KEY", "").strip()


def clean(text):
    return str(text).replace(KEY, "[key]") if KEY else str(text)


class Red(Exception):
    """A check that is not right."""


def named(error):
    """An error by its kind and what lies under it: the SDK's own sentence is only `Connection error.`"""
    under = error.__cause__ or error.__context__
    return f"{type(error).__name__}: {error}" + (f" ({type(under).__name__}: {under})" if under else "")


def need(right, why):
    if not right:
        raise Red(why)


def docker(*arguments):
    ran = subprocess.run(["docker", *arguments], capture_output=True, text=True, timeout=120)
    return ran.returncode, ran.stdout.strip(), ran.stderr.strip()


def tone(seconds=1.0, rate=16000):
    """A WAV of a plain tone, for calls whose text nobody checks."""
    out = io.BytesIO()
    with wave.open(out, "wb") as sound:
        sound.setnchannels(1)
        sound.setsampwidth(2)
        sound.setframerate(rate)
        at = (int(8000 * math.sin(i * 0.17)) for i in range(int(rate * seconds)))
        sound.writeframes(b"".join(struct.pack("<h", v) for v in at))
    return out.getvalue()


def seconds_of(sound):
    """A WAV's length by its bytes: a streamed one has no true length in its head."""
    need(sound[:4] == b"RIFF" and sound[8:12] == b"WAVE", "the answer is not a WAV")
    at = sound.find(b"fmt ")
    need(at > 0, "the WAV has no format")
    rate = struct.unpack("<I", sound[at + 16 : at + 20])[0]  # bytes a second
    need(rate > 0, "the WAV has no byte rate")
    return (len(sound) - 44) / rate


class Run:
    def __init__(self, args):
        self.args = args
        self.sdk = self.client(KEY)
        self.sound = tone()
        self.results = []

    def client(self, key):
        # The node's certificate goes in as docs/nodes/accounts.md says; the client is the SDK's own.
        if self.args.ca:
            os.environ["SSL_CERT_FILE"] = self.args.ca
        # One call is one request: a 503 here says "try again", which the SDK would do by itself.
        return openai.OpenAI(
            base_url=self.args.url.rstrip("/") + "/v1", api_key=key, max_retries=0, timeout=600
        )

    # -- the calls: (value, headers) ---------------------------------------------------------------

    def embeddings(self, sdk=None):
        texts = [
            "The cat sleeps on the warm sofa.",
            "On the warm sofa the cat sleeps.",
            "Quarterly tax forms are due in April.",
        ]
        raw = (sdk or self.sdk).embeddings.with_raw_response.create(
            model="text-embedding-3-small", input=texts
        )
        return [one.embedding for one in raw.parse().data], raw.headers

    def speech(self, sdk=None, text=SENTENCE):
        raw = (sdk or self.sdk).audio.speech.with_raw_response.create(
            model="tts-1", voice="nova", input=text, response_format="wav"
        )
        return raw.content, raw.headers

    def transcriptions(self, sdk=None):
        raw = (sdk or self.sdk).audio.transcriptions.with_raw_response.create(
            model="whisper-1", file=("spoken.wav", self.sound)
        )
        return raw.parse().text, raw.headers

    # -- what a right answer is ---------------------------------------------------------------------

    def right(self, name):
        """One real call; what it showed. Red when the content or the model's name is wrong."""
        begun = time.monotonic()
        try:
            value, headers = getattr(self, name)()
        except openai.APIStatusError as error:
            raise Red(f"{error.status_code} {self.sentence(error)}") from None
        except openai.APIError as error:
            raise Red(named(error)) from None
        model = SERVICES[name][2]
        served = headers.get("ragon-served-model")
        need(served == model, f"ragon-served-model is {served!r}, not {model!r}")
        need("model" in (headers.get("ragon-compat") or ""), "ragon-compat does not name `model`")
        need(headers.get("x-request-id"), "no x-request-id")
        said = getattr(self, f"right_{name}")(value)
        return f"{said}, {time.monotonic() - begun:.1f} s"

    @staticmethod
    def right_embeddings(vectors):
        need(len(vectors) == 3, f"{len(vectors)} vectors for 3 texts")
        need({len(v) for v in vectors} == {768}, "a vector does not have 768 numbers")
        lengths = [math.sqrt(sum(x * x for x in v)) for v in vectors]
        need(all(abs(n - 1) < 1e-3 for n in lengths), f"lengths {lengths} are not 1")
        near, far = (sum(a * b for a, b in zip(vectors[0], v, strict=True)) for v in vectors[1:])
        need(near > far + 0.1, f"like texts {near:.2f}, unlike texts {far:.2f}")
        return f"3 vectors of 768, like {near:.2f}, unlike {far:.2f}"

    def right_speech(self, sound):
        long = seconds_of(sound)
        need(1.5 < long < 20, f"{long:.1f} s of sound for a sentence of about 5 s")
        self.sound = sound  # what speech to text hears from now on
        return f"{long:.1f} s of sound"

    @staticmethod
    def right_transcriptions(text):
        heard = re.findall(r"[a-z]+", text.lower())
        lost = [word for word in WORDS if word not in heard]
        need(len(lost) <= 1, f"heard {text[:120]!r}, without {lost}")
        return f"heard {text.strip()[:90]!r}"

    @staticmethod
    def sentence(error):
        body = error.body if isinstance(error.body, dict) else {}
        return f"code={body.get('code')!r} {str(body.get('message') or error.body)[:300]}"

    # -- one check ----------------------------------------------------------------------------------

    def check(self, step, what, call):
        try:
            said, right = call(), True
        except Red as error:
            said, right = str(error), False
        except (openai.APIError, OSError, subprocess.SubprocessError, ValueError) as error:
            said, right = named(error), False
        self.note("ok" if right else "RED", step, what, said)
        return right

    def note(self, mark, step, what, said):
        at = datetime.now(UTC).strftime("%H:%M:%SZ")
        self.results.append([at, mark, step, what, clean(said)])
        print(clean(f"{at} {mark:4} {step:6} {what}: {said}"), flush=True)

    def switch(self, to):
        begun = time.monotonic()
        ran = subprocess.run(
            [*shlex.split(self.args.switch), to], capture_output=True, text=True, timeout=1500
        )
        need(ran.returncode == 0, f"exit {ran.returncode}: {(ran.stdout + ran.stderr)[-300:]}")
        return f"{time.monotonic() - begun:.0f} s {ran.stdout.strip()[-300:]}"

    # -- the steps ----------------------------------------------------------------------------------

    def off(self, step="off"):
        if not self.check(step, "switch off", lambda: self.switch("off")):
            return
        for name in SERVICES:
            self.check(step, name, lambda name=name: self.answered_as_before(name))
        for name in SWITCHED:
            self.check(step, f"container {name}", lambda name=name: self.gone(name))

    def back(self):
        self.off("back")

    def answered_as_before(self, name):
        """The engine answers, whatever it says: nothing in it is the services' doing."""
        try:
            _, headers = getattr(self, name)()
            status, said = 200, ""
        except openai.APIStatusError as error:
            headers, status, said = error.response.headers, error.status_code, self.sentence(error)
            need("service_unavailable" not in said, f"{status} {said}")
        marks = [h for h in ("ragon-served-model", "ragon-compat") if h in headers]
        need(not marks, f"{status} with {marks}")
        need(status not in (401, 403), f"{status}: the key was refused, so this shows nothing")
        return f"{status} {said}"

    @staticmethod
    def gone(name):
        code, state, said = docker("inspect", SERVICES[name][1], "--format", "{{.State.Status}}")
        need(code != 0, f"it is there: {state}")
        # Docker that does not answer is not a container that is gone.
        need(docker("ps", "--format", "{{.Names}}")[0] == 0, f"docker does not answer: {said}")
        return "gone"

    def ready(self, name):
        """Waits until the service gives a right answer; says which refusals came before it."""
        begun, seen = time.monotonic(), []
        while True:
            try:
                said = self.right(name)
                break
            except Red as error:
                why = str(error)
            if why not in seen:
                seen.append(why)
            waiting = why.startswith(("502 ", "503 "))
            need(waiting and time.monotonic() - begun < self.args.ready, " | ".join(seen[-3:]))
            time.sleep(self.args.pause)
        before = f"; before it: {' | '.join(seen)}" if seen else ""
        return f"after {time.monotonic() - begun:.0f} s: {said}{before}"

    def on(self):
        if not self.check("on", "switch on", lambda: self.switch("on")):
            return
        # Speech first: speech to text hears what it said.
        for name in ("speech", "embeddings", "transcriptions"):
            if self.check("on", f"{name} ready", lambda name=name: self.ready(name)):
                self.check("on", name, lambda name=name: self.right(name))
        for name in SERVICES:
            self.check("on", f"{name}, wrong key", lambda name=name: self.wrong_key(name))

    def wrong_key(self, name):
        try:
            getattr(self, name)(self.client(self.args.wrong_key))
        except openai.AuthenticationError as error:
            return f"401 {self.sentence(error)}"
        except openai.APIStatusError as error:
            raise Red(f"{error.status_code} {self.sentence(error)}") from None
        raise Red("a wrong key was served")

    def down(self):
        for name, (_, container, _, _) in SERVICES.items():
            code, _, said = docker("stop", container)
            self.check(
                "down", f"{name} stopped", lambda c=code, s=said: need(c == 0, s) or "stopped"
            )
            self.check("down", name, lambda name=name: self.refused(name))
            for other in SERVICES:
                if other != name:
                    self.check(
                        "down", f"{other} without {name}", lambda other=other: self.right(other)
                    )
            code, _, said = docker("start", container)
            self.check(
                "down", f"{name} started", lambda c=code, s=said: need(c == 0, s) or "started"
            )
            self.check("down", f"{name} again", lambda name=name: self.ready(name))

    def refused(self, name):
        """The documented refusal of a service that does not run, and no other one."""
        label, _, _, command = SERVICES[name]
        try:
            getattr(self, name)()
        except openai.APIStatusError as error:
            body = error.body if isinstance(error.body, dict) else {}
            got = (error.status_code, body.get("type"), body.get("code"))
            need(got == (503, "server_error", "service_unavailable"), f"{got} {self.sentence(error)}")
            message = str(body.get("message"))
            start = f"This node's {label} service is not running."
            need(message.startswith(start), f"another refusal: {message}")
            need(command in message, f"it does not name `{command}`: {message}")
            need(error.response.headers.get("x-should-retry") == "true", "no x-should-retry: true")
            return f"503 service_unavailable {message}"
        except openai.APIError as error:
            raise Red(named(error)) from None
        raise Red("it was served although its container is stopped")

    @staticmethod
    def group(container, name):
        """One file of the container's own memory group."""
        code, text, said = docker("exec", container, "cat", f"/sys/fs/cgroup/{name}")
        need(code == 0, f"{name} cannot be read: {said}")
        return text

    def memory_now(self, container):
        events = dict(line.split() for line in self.group(container, "memory.events").splitlines())
        found = {
            "peak": int(self.group(container, "memory.peak")) / MIB,
            "cap": self.group(container, "memory.max"),
            "max": int(events["max"]),
            "oom_kill": int(events["oom_kill"]),
        }
        # Last: a container that started anew while its numbers were read shows here.
        code, life, said = docker(
            "inspect", container, "--format", "{{.State.StartedAt}} {{.RestartCount}}"
        )
        need(code == 0, said)
        return found | {"life": life}

    def memory(self):
        """The rule, fixed before the run: see `within`. Then two texts at once, for the record."""
        container = SERVICES["speech"][1]
        text = (SENTENCE + " ") * (LONG // len(SENTENCE) + 1)
        text = text[:LONG]
        self.check("memory", "one text of 4,000", lambda: self.within(container, text))

        def twice():
            before = self.memory_now(container)
            with concurrent.futures.ThreadPoolExecutor(2) as pool:
                asked = [pool.submit(self.speech, None, text) for _ in range(2)]
            ends = [type(e).__name__ if (e := one.exception()) else "ok" for one in asked]
            after = self.memory_now(container)
            same = after["life"] == before["life"]
            return f"{ends}, peak {after['peak']:.0f} MiB, oom_kill {after['oom_kill']}, same life: {same}"

        for what, call in (
            ("two texts at once", twice),
            ("embeddings' peak", lambda: f"{self.memory_now(SERVICES['embeddings'][1])['peak']:.0f} MiB"),
        ):
            try:
                self.note("info", "memory", what, call())
            except (Red, openai.APIError, OSError, subprocess.SubprocessError, ValueError) as error:
                self.note("info", "memory", what, f"{type(error).__name__}: {error}")

    def within(self, container, text):
        """Peak under 2,048 MiB, the cap in force and never met, nothing killed for memory, no restart.

        The kernel holds the peak at the cap, so `max` counts how often more was wanted.
        """
        before = self.memory_now(container)
        need(before["cap"] == str(CAP_MIB * MIB), f"the cap is {before['cap']}, not 2 GiB")
        begun = time.monotonic()
        try:
            sound, _ = self.speech(None, text)
        except openai.APIError as error:
            why = f"{error.status_code} {self.sentence(error)}" if hasattr(error, "status_code") else named(error)
            took = time.monotonic() - begun
            raise Red(f"{why} after {took:.0f} s; memory {self.memory_now(container)}") from None
        took, after = time.monotonic() - begun, self.memory_now(container)
        need(after["life"] == before["life"], f"it started anew: {before['life']} -> {after['life']}")
        need(after["oom_kill"] == 0, f"{after['oom_kill']} processes killed for memory")
        need(after["max"] == 0, f"the cap was met {after['max']} times, peak {after['peak']:.0f} MiB")
        need(after["peak"] < CAP_MIB, f"peak {after['peak']:.0f} MiB, the limit is {CAP_MIB}")
        long = seconds_of(sound)
        need(long > LONG / 40, f"only {long:.0f} s of sound: the text was cut")
        return f"peak {after['peak']:.0f} MiB of {CAP_MIB}, {long:.0f} s of sound in {took:.0f} s"


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--url", required=True)
    parser.add_argument("--ca", help="the node's CA certificate")
    parser.add_argument("--switch", required=True)
    parser.add_argument("--only", default=",".join(STEPS))
    parser.add_argument("--out", required=True)
    parser.add_argument("--ready", type=float, default=READY_S)
    parser.add_argument("--pause", type=float, default=3)
    parser.add_argument("--wrong-key", default="sk-ragon-nobody-has-this-key")
    args = parser.parse_args()
    steps = args.only.split(",")
    if not KEY or not set(steps) <= set(STEPS):
        print("Set RAGON_API_KEY." if not KEY else f"Steps: {STEPS}", file=sys.stderr)
        return 2
    try:
        run = Run(args)
        for step in steps:
            getattr(run, step)()
    except Exception as error:  # a fault of this script is not a red check
        print(clean(f"BROKEN: {type(error).__name__}: {error}"), file=sys.stderr)
        return 2
    red = [f"{r[2]}/{r[3]}" for r in run.results if r[1] == "RED"]
    right = sum(r[1] == "ok" for r in run.results)
    with open(args.out, "w", encoding="utf-8") as out:
        json.dump({"sdk": openai.__version__, "steps": steps, "results": run.results}, out, indent=1)
    print(f"{right} right, {len(red)} red{': ' + ', '.join(red) if red else ''}", flush=True)
    return 1 if red or not right else 0


if __name__ == "__main__":
    sys.exit(main())
