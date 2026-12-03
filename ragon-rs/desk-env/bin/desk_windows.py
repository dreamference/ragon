"""Windows conversion limits and the shared blocking file lock."""

import ctypes
import msvcrt
from ctypes import wintypes

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
SIZE_T = ctypes.c_size_t


class BasicLimits(ctypes.Structure):
    """The basic fields of JOBOBJECT_EXTENDED_LIMIT_INFORMATION."""

    _fields_ = [
        ("per_process_time", ctypes.c_int64),
        ("per_job_time", ctypes.c_int64),
        ("flags", wintypes.DWORD),
        ("min_working_set", SIZE_T),
        ("max_working_set", SIZE_T),
        ("active_process_limit", wintypes.DWORD),
        ("affinity", SIZE_T),
        ("priority", wintypes.DWORD),
        ("scheduling", wintypes.DWORD),
    ]


class ExtendedLimits(ctypes.Structure):
    """Win32 layout for the job-wide memory and lifetime limits."""

    _fields_ = [
        ("basic", BasicLimits),
        ("io_counters", ctypes.c_uint64 * 6),
        ("process_memory", SIZE_T),
        ("job_memory", SIZE_T),
        ("peak_process_memory", SIZE_T),
        ("peak_job_memory", SIZE_T),
    ]


class Overlapped(ctypes.Structure):
    """Win32 file-lock offset and event fields."""

    _fields_ = [
        ("internal", SIZE_T),
        ("internal_high", SIZE_T),
        ("offset", wintypes.DWORD),
        ("offset_high", wintypes.DWORD),
        ("event", wintypes.HANDLE),
    ]


def _api(name, result, *args):
    function = getattr(kernel32, name)
    function.restype = result
    function.argtypes = args
    return function


def lock_file(file) -> None:
    """Lock the first byte exclusively until the file handle closes."""
    lock = _api(
        "LockFileEx",
        wintypes.BOOL,
        wintypes.HANDLE,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.DWORD,
        ctypes.POINTER(Overlapped),
    )
    if not lock(msvcrt.get_osfhandle(file.fileno()), 2, 0, 1, 0, ctypes.byref(Overlapped())):
        raise ctypes.WinError(ctypes.get_last_error())


def enter_job(cap: int) -> None:
    """Assign the isolated worker to a job before starting any children."""
    handle_type = wintypes.HANDLE
    create = _api("CreateJobObjectW", handle_type, ctypes.c_void_p, wintypes.LPCWSTR)
    current = _api("GetCurrentProcess", handle_type)
    close = _api("CloseHandle", wintypes.BOOL, handle_type)
    configure = _api(
        "SetInformationJobObject",
        wintypes.BOOL,
        handle_type,
        ctypes.c_int,
        ctypes.c_void_p,
        wintypes.DWORD,
    )
    assign = _api("AssignProcessToJobObject", wintypes.BOOL, handle_type, handle_type)

    job = create(None, None)
    if not job:
        raise ctypes.WinError(ctypes.get_last_error())
    limits = ExtendedLimits()
    limits.basic.flags = 0x0200 | 0x2000  # JOB_MEMORY | KILL_ON_JOB_CLOSE
    limits.job_memory = cap
    if not (
        configure(job, 9, ctypes.byref(limits), ctypes.sizeof(limits)) and assign(job, current())
    ):
        error = ctypes.get_last_error()
        close(job)
        raise ctypes.WinError(error)
    # The handle belongs to this worker until exit, when the OS closes it.
