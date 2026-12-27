"""Records what the engine metrics route served while the node monitor sampled it, then compares."""
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SAMPLES = int(os.environ.get("RAGON_184_SAMPLES", "6"))
REAL = os.environ.get("RAGON_184_ENGINE")
binary, out = sys.argv[1], sys.argv[2]
start = time.monotonic()
served = []  # one entry per answer of the metrics route


def meminfo():
    with open("/proc/meminfo") as f:
        kb = {line.split(":")[0]: int(line.split()[1]) for line in f}
    return (kb["MemTotal"] - kb["MemAvailable"]) * 1024, kb["MemTotal"] * 1024


def standin():
    """Counters that move with time: queue depth, speed and first-token time change every minute."""
    now = time.monotonic() - start
    tokens = count = total = 0.0
    for minute in range(int(now // 60) + 1):
        secs = min(60.0, now - 60 * minute)
        tokens += (40 + 15 * (minute % 4)) * secs
        count += secs
        total += secs * (0.2 + 0.1 * (minute % 3))
    return (f"ragon:num_running_reqs 2\nragon:num_queue_reqs {int(now // 60) % 5}\n"
            f"ragon:generation_tokens_total {tokens}\n"
            f"ragon:time_to_first_token_seconds_sum {total}\n"
            f"ragon:time_to_first_token_seconds_count {count}\n")


def figures(body):
    found = {}
    for line in body.splitlines():
        if line.startswith("ragon:"):
            name = line.split("{")[0].split()[0][6:]
            found[name] = found.get(name, 0.0) + float(line.split()[-1])
    return found


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if REAL:
            try:
                with urllib.request.urlopen(f"http://{REAL}{self.path}", timeout=10) as answer:
                    body = answer.read()
            except OSError:
                self.send_error(502)
                return
        else:
            body = standin().encode() if self.path == "/metrics" else b"{}"
        if self.path == "/metrics":
            served.append({"at": time.time(), "figures": figures(body.decode()), "mem": meminfo()})
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def load(stop):
    """Real engine only: keep a few long answers being written."""
    model = json.load(urllib.request.urlopen(f"http://{REAL}/v1/models", timeout=10))["data"][0]["id"]
    ask = json.dumps({"model": model, "max_tokens": 512,
                      "messages": [{"role": "user", "content": "Write a long story about a lighthouse."}]}).encode()

    def one():
        while not stop.is_set():
            try:
                urllib.request.urlopen(urllib.request.Request(
                    f"http://{REAL}/v1/chat/completions", ask, {"Content-Type": "application/json"}), timeout=600).read()
            except OSError:
                time.sleep(2)

    for _ in range(int(os.environ.get("RAGON_184_STREAMS", "4"))):
        threading.Thread(target=one, daemon=True).start()


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
stop = threading.Event()
if REAL:
    load(stop)

# A root of its own: the monitor then starts none of its repair, health or fleet workers, and the
# host is only read. /proc is the real one.
root = tempfile.mkdtemp(prefix="node-", dir=out)
os.symlink("/proc", os.path.join(root, "proc"))
os.makedirs(os.path.join(root, "cfg"))
with open(os.path.join(root, "cfg", "config.toml"), "w") as f:
    f.write("[features]\ntelemetry = true\n")
db = os.path.join(out, "monitor.db")
env = dict(os.environ, CODEX_HOME="/cfg", HOME=root)
env.pop("NOTIFY_SOCKET", None)
monitor = subprocess.Popen([binary, "run", "--root", root, "--db", db, "--port", "1",
                            "--engine-port", str(server.server_address[1])], env=env)
held = []
try:
    for minute in range(SAMPLES):
        time.sleep(60)
        # Memory has to move for its series to be worth comparing.
        held = [] if minute > SAMPLES // 2 else held + [bytes([minute + 1]) * (1 << 29)]
    time.sleep(5)
    assert monitor.poll() is None, "the monitor stopped"
finally:
    monitor.terminate()
    monitor.wait(30)
    stop.set()

con = sqlite3.connect(db)
rows = con.execute("SELECT m.ts, i.queue_depth, i.first_token_secs, m.tokens_per_sec, m.mem_used_bytes,"
                   " m.mem_total_bytes FROM metrics m JOIN instruments i ON i.ts = m.ts ORDER BY m.ts").fetchall()
charts = json.loads(subprocess.check_output([binary, "instruments", "--days", "1", "--db", db]))
failures, table, before = [], [], None
if len(rows) < SAMPLES:
    failures.append(f"{len(rows)} samples, {SAMPLES} expected")
for ts, queue, first, speed, used, total in rows:
    near = min(served, key=lambda s: abs(s["at"] - ts))
    now, mem = near["figures"], near["mem"]
    want = {"queue": now.get("num_queue_reqs"), "first": None, "speed": None, "mem": mem[0]}
    if before:
        tokens, secs = now.get("generation_tokens_total"), near["at"] - before["at"]
        if tokens is not None:
            want["speed"] = (tokens - before["figures"]["generation_tokens_total"]) / secs
        sums = [f.get("time_to_first_token_seconds_sum", 0.0) for f in (before["figures"], now)]
        counts = [f.get("time_to_first_token_seconds_count", 0.0) for f in (before["figures"], now)]
        if counts[1] > counts[0]:
            want["first"] = (sums[1] - sums[0]) / (counts[1] - counts[0])
    got = {"queue": queue, "first": first, "speed": speed, "mem": used}
    # The row's time is whole seconds, so a rate over one minute is good to about 2 %.
    allowed = {"queue": 0.0, "first": 0.001, "speed": 0.05 * (want["speed"] or 0) + 0.5, "mem": 0.02 * total}
    for name in got:
        if name in ("first", "speed") and before is None:
            continue
        if want[name] is None and got[name] is None:
            continue
        if want[name] is None or got[name] is None or abs(got[name] - want[name]) > allowed[name]:
            failures.append(f"ts {ts} {name}: recorded {got[name]}, source {want[name]}")
    if abs(near["at"] - ts) > 60:
        failures.append(f"ts {ts}: no answer of the metrics route within one interval")
    table.append({"ts": ts, "recorded": got, "source": want})
    before = near
for name in ("ragon.engine.queue_depth", "ragon.engine.first_token", "ragon.engine.output_speed", "ragon.node.memory_used"):
    if not charts.get(name, {}).get("points"):
        failures.append(f"the viewer document has no point for {name}")
for name, column in (("queue", "queue"), ("speed", "speed")):
    if len({round(r["recorded"][column] or 0) for r in table}) < 2 and not REAL:
        failures.append(f"the {name} series never moved")
with open(os.path.join(out, "series.json"), "w") as f:
    json.dump({"engine": "real" if REAL else "stand-in", "samples": table, "charts": charts, "failures": failures}, f, indent=1)
for row in table:
    print(json.dumps(row))
print("\n".join(failures) or f"{len(table)} samples match their sources")
sys.exit(1 if failures else 0)
