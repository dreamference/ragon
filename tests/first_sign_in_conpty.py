"""A Windows pseudoconsole for driving the packaged terminal in the sign-in tests."""

import ctypes
import os
import subprocess
from collections.abc import Mapping
from contextlib import ExitStack
from ctypes import wintypes
from pathlib import Path
from queue import Empty, Queue
from threading import Thread
from typing import BinaryIO

# The Win32 definitions below are imported only on Windows.
HANDLE = wintypes.HANDLE
DWORD = wintypes.DWORD
PTR = ctypes.c_void_p
KERNEL = ctypes.WinDLL("kernel32", use_last_error=True)
STARTF_USESTDHANDLES = 0x00000100
EXTENDED_STARTUPINFO_PRESENT = 0x00080000
CREATE_UNICODE_ENVIRONMENT = 0x00000400
PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE = 0x00020016
WAIT_OBJECT_0 = 0
WAIT_TIMEOUT = 258


class Coord(ctypes.Structure):
    """Win32 console dimensions."""

    _fields_ = [("x", ctypes.c_short), ("y", ctypes.c_short)]


class StartupInfo(ctypes.Structure):
    """Win32 STARTUPINFOW layout."""

    _fields_ = [
        ("cb", DWORD),
        ("reserved", wintypes.LPWSTR),
        ("desktop", wintypes.LPWSTR),
        ("title", wintypes.LPWSTR),
        ("x", DWORD),
        ("y", DWORD),
        ("x_size", DWORD),
        ("y_size", DWORD),
        ("x_chars", DWORD),
        ("y_chars", DWORD),
        ("fill", DWORD),
        ("flags", DWORD),
        ("show", wintypes.WORD),
        ("reserved_size", wintypes.WORD),
        ("reserved_bytes", PTR),
        ("stdin", HANDLE),
        ("stdout", HANDLE),
        ("stderr", HANDLE),
    ]


class StartupInfoEx(ctypes.Structure):
    """Win32 STARTUPINFOEXW with the pseudoconsole attribute."""

    _fields_ = [("startup", StartupInfo), ("attributes", PTR)]


class ProcessInfo(ctypes.Structure):
    """Win32 PROCESS_INFORMATION for the process this test owns."""

    _fields_ = [("process", HANDLE), ("thread", HANDLE), ("pid", DWORD), ("tid", DWORD)]


KERNEL.CreatePseudoConsole.argtypes = [
    Coord,
    HANDLE,
    HANDLE,
    DWORD,
    ctypes.POINTER(HANDLE),
]
KERNEL.ClosePseudoConsole.argtypes = [HANDLE]
KERNEL.ClosePseudoConsole.restype = None
KERNEL.InitializeProcThreadAttributeList.argtypes = [
    PTR,
    DWORD,
    DWORD,
    ctypes.POINTER(ctypes.c_size_t),
]
KERNEL.UpdateProcThreadAttribute.argtypes = [
    PTR,
    DWORD,
    ctypes.c_size_t,
    PTR,
    ctypes.c_size_t,
    PTR,
    PTR,
]
KERNEL.DeleteProcThreadAttributeList.argtypes = [PTR]
KERNEL.DeleteProcThreadAttributeList.restype = None
KERNEL.CreateProcessW.argtypes = [
    wintypes.LPCWSTR,
    wintypes.LPWSTR,
    PTR,
    PTR,
    wintypes.BOOL,
    DWORD,
    PTR,
    wintypes.LPCWSTR,
    ctypes.POINTER(StartupInfoEx),
    ctypes.POINTER(ProcessInfo),
]
KERNEL.CloseHandle.argtypes = [HANDLE]
KERNEL.WaitForSingleObject.argtypes = [HANDLE, DWORD]
KERNEL.WaitForSingleObject.restype = DWORD
KERNEL.TerminateProcess.argtypes = [HANDLE, wintypes.UINT]


def checked(success: int) -> None:
    """Raise the Windows error for a failed BOOL call."""
    if not success:
        raise ctypes.WinError(ctypes.get_last_error())


def spawn(
    binary: str,
    args: tuple[str, ...],
    folder: Path,
    env: Mapping[str, str],
    console: HANDLE,
) -> int:
    """Create the test process inside the pseudoconsole with its private environment."""
    size = ctypes.c_size_t()
    KERNEL.InitializeProcThreadAttributeList(None, 1, 0, ctypes.byref(size))
    attributes = ctypes.create_string_buffer(size.value)
    checked(KERNEL.InitializeProcThreadAttributeList(attributes, 1, 0, ctypes.byref(size)))
    try:
        checked(
            KERNEL.UpdateProcThreadAttribute(
                attributes,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
                console,
                ctypes.sizeof(HANDLE),
                None,
                None,
            )
        )
        startup = StartupInfoEx()
        startup.startup.cb = ctypes.sizeof(startup)
        # Null standard handles let ConPTY attach its console even when the parent redirects I/O.
        startup.startup.flags = STARTF_USESTDHANDLES
        startup.attributes = ctypes.cast(attributes, PTR)
        cmdline = ctypes.create_unicode_buffer(subprocess.list2cmdline([binary, *args]))
        block = "\0".join(f"{key}={env[key]}" for key in sorted(env, key=str.upper))
        environment = ctypes.create_unicode_buffer(block + "\0")
        process = ProcessInfo()
        checked(
            KERNEL.CreateProcessW(
                binary,
                cmdline,
                None,
                None,
                False,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                environment,
                str(folder),
                ctypes.byref(startup),
                ctypes.byref(process),
            )
        )
        KERNEL.CloseHandle(process.thread)
        return process.process
    finally:
        KERNEL.DeleteProcThreadAttributeList(attributes)


class ConPty:
    """The input, output and lifetime of one owned Windows pseudoconsole."""

    def __init__(
        self,
        binary: str,
        args: tuple[str, ...],
        folder: Path,
        env: Mapping[str, str],
        rows: int,
        columns: int,
    ) -> None:
        import msvcrt

        self._output: Queue[bytes | OSError | None] = Queue()
        self._console = HANDLE()
        with ExitStack() as opening, ExitStack() as reading:
            with ExitStack() as console_ends:
                input_read, self._input = os.pipe()
                opening.callback(os.close, self._input)
                console_ends.callback(os.close, input_read)
                msvcrt.setmode(self._input, os.O_BINARY)
                output_read, output_write = os.pipe()
                stream = reading.enter_context(os.fdopen(output_read, "rb", buffering=0))
                console_ends.callback(os.close, output_write)
                result = KERNEL.CreatePseudoConsole(
                    Coord(columns, rows),
                    msvcrt.get_osfhandle(input_read),
                    msvcrt.get_osfhandle(output_write),
                    0,
                    ctypes.byref(self._console),
                )
                if result:
                    raise OSError(
                        f"CreatePseudoConsole failed with HRESULT 0x{result & 0xFFFFFFFF:08x}"
                    )
            self._reader = Thread(target=self._drain, args=(stream,), daemon=True)
            try:
                self._reader.start()
                reading.pop_all()  # The reader now owns the pipe.
                self._process = spawn(binary, args, folder, env, self._console)
            except BaseException:
                KERNEL.ClosePseudoConsole(self._console)
                if self._reader.is_alive():
                    self._reader.join(timeout=5)
                raise
            opening.pop_all()

    def _drain(self, stream: BinaryIO) -> None:
        # Drain while ClosePseudoConsole runs. On older Windows it can wait for output to be read.
        try:
            with stream:
                while chunk := stream.read(8192):
                    self._output.put(chunk)
        except OSError as error:
            self._output.put(error)
        finally:
            self._output.put(None)

    def send(self, data: str) -> None:
        """Write the same UTF-8 bytes a terminal sends for the typed characters."""
        encoded = memoryview(data.encode())
        while encoded:
            encoded = encoded[os.write(self._input, encoded) :]

    def read_nonblocking(self, _size: int, timeout: float) -> bytes:
        """Wait up to timeout for output, or raise EOFError when the console ends."""
        try:
            item = self._output.get(timeout=timeout)
        except Empty as error:
            raise TimeoutError from error
        if isinstance(item, OSError):
            raise item
        if item is None:
            self._output.put(None)
            raise EOFError
        return item

    def isalive(self) -> bool:
        """Whether the process started in this pseudoconsole is still running."""
        result = KERNEL.WaitForSingleObject(self._process, 0)
        if result == WAIT_TIMEOUT:
            return True
        checked(result == WAIT_OBJECT_0)
        return False

    def close(self, force: bool) -> None:
        """Close the console and release its process and pipe handles."""
        try:
            if force and self.isalive():
                checked(KERNEL.TerminateProcess(self._process, 1))
        finally:
            KERNEL.ClosePseudoConsole(self._console)
            os.close(self._input)
            self._reader.join(timeout=5)
            KERNEL.CloseHandle(self._process)
            if self._reader.is_alive():
                raise RuntimeError("ConPTY output did not close")
