"""Starts Sakjo on a separate hidden desktop with a temporary data folder and reports
first paint, list time, working set and idle CPU. Nothing appears on the user's desktop.
Usage: python bench-hidden.py RUNS EXE [EXE ...]"""
import ctypes as C, os, sys, tempfile, time, statistics as st
from ctypes import wintypes as W
u, k, ps = C.WinDLL("user32", use_last_error=True), C.WinDLL("kernel32", use_last_error=True), C.WinDLL("psapi")
class SI(C.Structure):
    _fields_ = [("cb", W.DWORD), ("r", W.LPWSTR), ("desk", W.LPWSTR), ("title", W.LPWSTR)] + [(c, W.DWORD) for c in "xywhabcf"] + [("show", W.WORD), ("n", W.WORD), ("p", C.c_void_p), ("i", W.HANDLE), ("o", W.HANDLE), ("e", W.HANDLE)]
class PI(C.Structure):
    _fields_ = [("p", W.HANDLE), ("t", W.HANDLE), ("pid", W.DWORD), ("tid", W.DWORD)]
class MEM(C.Structure):
    _fields_ = [("cb", W.DWORD), ("f", W.DWORD)] + [(f"s{i}", C.c_size_t) for i in range(8)]
u.CreateDesktopW.restype = W.HANDLE
u.CreateDesktopW.argtypes = [W.LPCWSTR, C.c_void_p, C.c_void_p, W.DWORD, W.DWORD, C.c_void_p]
k.TerminateProcess.argtypes = k.WaitForSingleObject.argtypes = [W.HANDLE, W.DWORD]
ps.GetProcessMemoryInfo.argtypes = [W.HANDLE, C.POINTER(MEM), W.DWORD]
k.GetProcessTimes.argtypes = [W.HANDLE] + [C.POINTER(C.c_ulonglong)] * 4
def cpu(h):
    v = [C.c_ulonglong() for _ in range(4)]
    k.GetProcessTimes(h, *[C.byref(x) for x in v])
    return (v[2].value + v[3].value) / 1e7
def run(exe, home, settle):
    """One start. Returns the lines Sakjo wrote with --profile, working set and idle CPU."""
    desk = u.CreateDesktopW("SakjoBench", None, None, 0, 0x10000000, None)
    assert desk, C.get_last_error()
    out = os.path.join(home, "first-paint.txt")
    if os.path.exists(out): os.remove(out)
    env = dict(os.environ, LOCALAPPDATA=home)
    block = C.create_unicode_buffer("".join(f"{a}={b}\0" for a, b in sorted(env.items(), key=lambda x: x[0].upper())) + "\0")
    si, pi = SI(), PI(); si.cb = C.sizeof(si); si.desk = "SakjoBench"
    ok = k.CreateProcessW(exe, C.create_unicode_buffer(f'"{exe}" --profile'), None, None, False, 0x400, block, home, C.byref(si), C.byref(pi))
    assert ok, C.get_last_error()
    try:
        time.sleep(settle)
        m = MEM(); m.cb = C.sizeof(m); ps.GetProcessMemoryInfo(pi.p, C.byref(m), m.cb)
        a = cpu(pi.p); time.sleep(1); idle = cpu(pi.p) - a
        text = open(out).read().split("\n") if os.path.exists(out) else ["no paint"]
        return [t for t in text if t], m.s1 / 2**20, idle
    finally:
        k.TerminateProcess(pi.p, 0); k.WaitForSingleObject(pi.p, 3000)
        k.CloseHandle(pi.p); k.CloseHandle(pi.t); u.CloseDesktop(W.HANDLE(desk))
if __name__ == "__main__":
    runs, exes = int(sys.argv[1]), [os.path.abspath(e) for e in sys.argv[2:]]
    homes = {e: tempfile.mkdtemp(prefix="sakjo-bench-") for e in exes}
    for i in range(runs + 1):  # The first pass has an empty cache. Alternating keeps it fair.
        for e in exes:
            t, ws, idle = run(e, homes[e], 5 if i == 0 else 2.5)
            print("empty " if i == 0 else "cached", os.path.relpath(e), f"WS={ws:.1f} MiB idle={idle:.3f}s", *t, flush=True)
