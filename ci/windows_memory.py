"""Win32 process snapshots for profile_catalog (Python standard library only)."""

import ctypes as ct
from ctypes.wintypes import BOOL, DWORD, FILETIME, HANDLE, LONG, WCHAR

TH32CS_SNAPPROCESS = 2
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
ERROR_NO_MORE_FILES = 18


class ProcessEntry(ct.Structure):
    _fields_ = [
        ("size", DWORD), ("usage", DWORD), ("pid", DWORD),
        ("heap", ct.c_size_t), ("module", DWORD), ("threads", DWORD),
        ("parent", DWORD), ("priority", LONG), ("flags", DWORD),
        ("exe", WCHAR * 260),
    ]


class MemoryCounters(ct.Structure):
    _fields_ = [
        ("size", DWORD), ("faults", DWORD),
        ("peak_ws", ct.c_size_t), ("ws", ct.c_size_t),
        ("paged_peak", ct.c_size_t), ("paged", ct.c_size_t),
        ("nonpaged_peak", ct.c_size_t), ("nonpaged", ct.c_size_t),
        ("pagefile", ct.c_size_t), ("pagefile_peak", ct.c_size_t),
        ("private", ct.c_size_t),
    ]


_kernel = ct.WinDLL("kernel32", use_last_error=True)


def _bind(name, result, *arguments):
    function = getattr(_kernel, name)
    function.argtypes = arguments
    function.restype = result
    return function


_snapshot = _bind("CreateToolhelp32Snapshot", HANDLE, DWORD, DWORD)
_first = _bind("Process32FirstW", BOOL, HANDLE, ct.POINTER(ProcessEntry))
_next = _bind("Process32NextW", BOOL, HANDLE, ct.POINTER(ProcessEntry))
_open = _bind("OpenProcess", HANDLE, DWORD, BOOL, DWORD)
_close = _bind("CloseHandle", BOOL, HANDLE)
_read = _bind("K32GetProcessMemoryInfo", BOOL, HANDLE, ct.POINTER(MemoryCounters), DWORD)
_times = _bind("GetProcessTimes", BOOL, HANDLE, *([ct.POINTER(FILETIME)] * 4))


def cpu_seconds(pid: int) -> float:
    """Native CPU time across all threads, excluding the sampler and children."""
    handle = _open(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        raise ct.WinError(ct.get_last_error())
    try:
        created, exited, kernel, user = FILETIME(), FILETIME(), FILETIME(), FILETIME()
        if not _times(handle, ct.byref(created), ct.byref(exited), ct.byref(kernel), ct.byref(user)):
            raise ct.WinError(ct.get_last_error())
        ticks = sum((v.dwHighDateTime << 32) | v.dwLowDateTime for v in (kernel, user))
        return ticks / 10_000_000
    finally:
        _close(handle)


def process_tree() -> dict[int, list[int]]:
    handle = _snapshot(TH32CS_SNAPPROCESS, 0)
    if handle == ct.c_void_p(-1).value:
        raise ct.WinError(ct.get_last_error())
    result = {}
    try:
        entry = ProcessEntry(ct.sizeof(ProcessEntry))
        valid = _first(handle, ct.byref(entry))
        while valid:
            result.setdefault(entry.parent, []).append(entry.pid)
            valid = _next(handle, ct.byref(entry))
        if ct.get_last_error() != ERROR_NO_MORE_FILES:
            raise ct.WinError(ct.get_last_error())
    finally:
        _close(handle)
    return result


def memory(pid: int) -> tuple[int, int]:
    handle = _open(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        return 0, 0
    try:
        counters = MemoryCounters(ct.sizeof(MemoryCounters))
        if _read(handle, ct.byref(counters), counters.size):
            return counters.ws, counters.private
        return 0, 0
    finally:
        _close(handle)


def sample(root: int) -> tuple[tuple[int, int, int, int], bool]:
    tree = process_tree()
    native_ws, native_private = memory(root)
    ws, private = native_ws, native_private
    seen = {root}
    remaining = tree.get(root, [])
    partial = False
    while remaining:
        pid = remaining.pop()
        if pid in seen:
            continue
        seen.add(pid)
        child_ws, child_private = memory(pid)
        partial |= child_ws == 0
        ws += child_ws
        private += child_private
        remaining.extend(tree.get(pid, []))
    return (native_ws, native_private, ws, private), partial
