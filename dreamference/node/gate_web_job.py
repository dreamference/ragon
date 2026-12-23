"""The program one request of the gate's web service runs (`gate_web_service.py`)."""

import subprocess
import threading


class GateWebJob:
    """The program of one request, which ends when the request's client has gone."""

    def __init__(self) -> None:
        """No program yet."""
        self._lock = threading.Lock()
        self._process: subprocess.Popen[str] | None = None
        self.gone = False

    def started(self, process: "subprocess.Popen[str]") -> None:
        """Takes the program that now runs; one that starts too late is ended at once."""
        with self._lock:
            self._process = process
            if self.gone:
                process.kill()

    def stop(self) -> None:
        """Ends the program, the one that runs or the one about to; nothing after its end."""
        with self._lock:
            self.gone = True
            if self._process is not None:
                self._process.kill()
