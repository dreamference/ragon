"""Every program of a scratch machine for the Signal tests: it asks the test what to print.

`messenger_signal.SignalHost` puts copies of this file under the names of `sudo`, `signal-cli` and the
others. The folder above the copy holds the port of the test, which gets the name and the arguments and
answers with the output and the exit code; a running signal-cli's lines go both ways.
"""

import json
import os
import socket
import sys
from pathlib import Path
from threading import Thread


def main():
    host = next(each for each in Path(sys.argv[0]).parents if (each / "signal-port").is_file())
    link = socket.create_connection(("127.0.0.1", int((host / "signal-port").read_text())))
    arguments = sys.argv[1:]
    given = sys.stdin.read() if {"tee", "account-bind", "sh"} & set(arguments) else ""
    call = {"name": Path(sys.argv[0]).stem, "arguments": arguments, "given": given}
    link.sendall(json.dumps(call).encode() + b"\n")
    with link.makefile("rb", buffering=0) as answers:
        first = json.loads(answers.readline())
        if "code" in first:
            print(first["output"], end="", flush=True)
            sys.exit(first["code"])
        # A signal-cli that stays: it ends when the bridge closes its input or the test the link.
        Thread(target=to_test, args=(link,), daemon=True).start()
        while line := answers.readline():
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()


def to_test(link):
    """The bridge's requests, until it closes its end."""
    while piece := os.read(0, 65536):
        link.sendall(piece)
    os._exit(0)


if __name__ == "__main__":
    main()
