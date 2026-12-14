"""Exercise the real Studio binary, not its mock preview. Verify disk order."""
import ctypes as C
from ctypes import wintypes as W
from pathlib import Path
import json, subprocess, tempfile, time

user=C.windll.user32
try: user.SetProcessDpiAwarenessContext(C.c_void_p(-4))
except Exception: pass
CALLBACK=C.WINFUNCTYPE(W.BOOL,W.HWND,W.LPARAM)
user.EnumWindows.argtypes=[CALLBACK,W.LPARAM]
user.GetWindowThreadProcessId.argtypes=[W.HWND,C.POINTER(W.DWORD)]
user.IsWindowVisible.argtypes=[W.HWND]
user.ClientToScreen.argtypes=[W.HWND,C.POINTER(W.POINT)]
user.SetWindowPos.argtypes=[W.HWND,W.HWND,C.c_int,C.c_int,C.c_int,C.c_int,W.UINT]
user.SetForegroundWindow.argtypes=[W.HWND]
user.SetCursorPos.argtypes=[C.c_int,C.c_int]
user.mouse_event.argtypes=[W.DWORD,W.DWORD,W.DWORD,W.DWORD,C.c_size_t]

def window_for(pid):
    found=[]
    @CALLBACK
    def visit(hwnd,_):
        owner=W.DWORD()
        user.GetWindowThreadProcessId(hwnd,C.byref(owner))
        if owner.value==pid and user.IsWindowVisible(hwnd): found.append(hwnd)
        return True
    user.EnumWindows(visit,0)
    return found[0] if found else None

def until(check,message):
    deadline=time.monotonic()+10
    while time.monotonic()<deadline:
        value=check()
        if value: return value
        time.sleep(.1)
    raise AssertionError(message)

with tempfile.TemporaryDirectory() as temp:
    lib=Path(temp)/"library.json"
    proc=subprocess.Popen([str(Path("target/release/veloce.exe").resolve()),"studio-drag-probe",str(lib)])
    try:
        hwnd=until(lambda:window_for(proc.pid),"production drag window absent")
        user.SetWindowPos(hwnd,W.HWND(-1),20,20,0,0,0x0001|0x0040)
        user.SetForegroundWindow(hwnd)
        time.sleep(.7)
        origin=W.POINT()
        assert user.ClientToScreen(hwnd,C.byref(origin))
        def order():
            try: return [x["id"] for x in json.loads(lib.read_text(encoding="utf-8"))["playlists"][0]["items"]]
            except (FileNotFoundError,PermissionError,json.JSONDecodeError): return []
        until(lambda:order()==["AAAAAAAAAAA","BBBBBBBBBBB"],"fixture order missing")
        # Header 58 + content padding 22 + detail rows 375 + row center 31.
        y1=origin.y+486
        y2=y1+65
        def drag(x,first,last):
            user.SetCursorPos(origin.x+x,first)
            time.sleep(.1)
            user.mouse_event(0x0002,0,0,0,0)
            time.sleep(.12)
            for n in range(1,11):
                user.SetCursorPos(origin.x+x,round(first+(last-first)*n/10))
                time.sleep(.03)
            user.mouse_event(0x0004,0,0,0,0)
        drag(217,y2,y1)
        until(lambda:order()==["BBBBBBBBBBB","AAAAAAAAAAA"],"production grip drag failed")
        drag(320,y1,y2)
        until(lambda:order()==["AAAAAAAAAAA","BBBBBBBBBBB"],"production title-row drag failed")
        print("sidecar_production_manual_drag_persistence=PASS")
    finally:
        proc.terminate()
        proc.wait(timeout=8)
