"""Read active watts at the outlet and keep the three raw hour-long series."""

from __future__ import annotations

import json
import math
import threading
import time
from concurrent.futures import ThreadPoolExecutor

from replay import request

SECONDS = 3600
LOAD = {"idle": 0, "one": 1, "several": 6}


def read_meter(url, device):
    # Both calls are read-only. The model code identifies the metered EU plug.
    with request(url, "/rpc/Shelly.GetDeviceInfo", timeout=2) as reply:
        info = json.load(reply)
    if info["id"] != device or info["model"] != "S3PL-00112EU":
        raise ValueError("different outlet meter")
    return info["model"]


def hour(clients, mode, url, device, journal):
    model = read_meter(url, device)
    seats = list(range(LOAD[mode]))
    with ThreadPoolExecutor(max_workers=1) as pool:
        stop, ready = threading.Event(), threading.Event()
        load = pool.submit(clients.group, seats, len(seats), 0, stop, ready) if seats else None
        try:
            if load and not ready.wait(200):
                if load.done():
                    load.result()
                raise TimeoutError("load did not warm up")
            start = time.perf_counter()
            for index in range(SECONDS + 1):
                time.sleep(max(0, start + index - time.perf_counter()))
                if load and load.done():
                    load.result()
                    raise ValueError("load ended during sampled hour")
                with request(url, "/rpc/Switch.GetStatus?id=0", timeout=2) as reply:
                    reading = json.load(reply)
                at, utc = time.perf_counter(), time.time()
                watts = reading["apower"]
                if not (
                    reading["output"] is True
                    and type(watts) in (float, int)
                    and math.isfinite(watts)
                    and watts > 0
                ):
                    raise ValueError("outlet returned invalid active watts")
                lateness = at - start - index
                if index == 0:
                    start = at
                journal.put(
                    mode=mode,
                    index=index,
                    at=at,
                    utc=utc,
                    watts=watts,
                    meter=device,
                    model=model,
                    due=start + index,
                    energy_wh=reading.get("aenergy", {}).get("total"),
                )
                if abs(lateness) > 0.45:
                    raise ValueError("late outlet sample")
        finally:
            stop.set()
            if load:
                load.result()
    read_meter(url, device)
