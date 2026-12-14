"""Exercise the real Studio binary and verify the resulting saved order."""
import ctypes as C
from ctypes import wintypes as W
from pathlib import Path
import json, subprocess, tempfile, time
from PIL import ImageGrab

user=C.windll.user32
try: user.SetProcessDpiAwarenessContext(C.c_void_p(-4))
except Exception: pass
CALLBACK=C.WINFUNCTYPE(W.BOOL,W.HWND,W.LPARAM)
user.EnumWindows.argtypes=[CALLBACK,W.LPARAM]
user.GetWindowThreadProcessId.argtypes=[W.HWND,C.POINTER(W.DWORD)]
user.IsWindowVisible.argtypes=[W.HWND]
user.ClientToScreen.argtypes=[W.HWND,C.POINTER(W.POINT)]
user.GetClientRect.argtypes=[W.HWND,C.POINTER(W.RECT)]
user.SetWindowPos.argtypes=[W.HWND,W.HWND,C.c_int,C.c_int,C.c_int,C.c_int,W.UINT]
user.SetForegroundWindow.argtypes=[W.HWND]
user.GetForegroundWindow.restype=W.HWND
user.WindowFromPoint.argtypes=[W.POINT]
user.WindowFromPoint.restype=W.HWND
user.GetAncestor.argtypes=[W.HWND,W.UINT]
user.GetAncestor.restype=W.HWND
user.SetCursorPos.argtypes=[C.c_int,C.c_int]
user.mouse_event.argtypes=[W.DWORD,W.DWORD,W.DWORD,W.DWORD,C.c_size_t]

def window_for(pid):
    found=[]
    @CALLBACK
    def visit(hwnd,_):
        owner=W.DWORD()
        user.GetWindowThreadProcessId(hwnd,C.byref(owner))
        if owner.value == pid and user.IsWindowVisible(hwnd):
            # Ignore zero-area helper windows and wait for the actual client.
            rect = W.RECT()
            if user.GetClientRect(hwnd, C.byref(rect)) and rect.right > 0 and rect.bottom > 0:
                found.append(hwnd)
        return True
    user.EnumWindows(visit,0)
    return found[0] if found else None

def until(check,message,seconds=5):
    deadline=time.monotonic()+seconds
    while time.monotonic()<deadline:
        value=check()
        if value: return value
        time.sleep(.05)
    raise AssertionError(message)

def read_json(path):
    try: return json.loads(path.read_text(encoding="utf-8"))
    except (FileNotFoundError,PermissionError,json.JSONDecodeError): return {}

with tempfile.TemporaryDirectory() as temp:
    lib=Path(temp)/"library.json"
    report=lib.with_name("geometry.json")
    proc=subprocess.Popen([str(Path("target/release/veloce.exe").resolve()),"studio-drag-probe",str(lib)])
    try:
        hwnd=until(lambda:window_for(proc.pid),"production drag window absent",10)
        assert user.SetWindowPos(hwnd,W.HWND(-1),12,12,0,0,0x0001|0x0040)
        user.SetForegroundWindow(hwnd)
        until(lambda:user.GetForegroundWindow()==hwnd,"drag window is not foreground")
        def order():
            return [x["id"] for x in read_json(lib).get("playlists",[{}])[0].get("items",[])]
        def geometry(): return read_json(report)
        until(lambda:order()==["AAAAAAAAAAA","BBBBBBBBBBB"],"fixture order missing")
        g=until(lambda:(s if (s:=geometry()) and s["rows"]==2 and s["page"]==7 else None),"layout report missing")
        origin=W.POINT(); rect=W.RECT()
        assert user.ClientToScreen(hwnd,C.byref(origin))
        assert user.GetClientRect(hwnd,C.byref(rect))
        # SLINT_SCALE_FACTOR=1 in CI. Coordinates are live logical layout
        # coordinates, and zoom is part of that layout.
        assert (rect.right,rect.bottom)==(820,680),f"unexpected drag client size: {rect.right}x{rect.bottom}"
        scale=g["zoom"]/100
        y1=round(origin.y+g["top"]+g["height"]/2)
        y2=round(y1+g["pitch"])
        grip=round(origin.x+g["x"]+17*scale)
        title=round(origin.x+g["x"]+110*scale)
        print(f"native drag layout={g} origin=({origin.x},{origin.y})",flush=True)
        def capture(name):
            Path("snapshots").mkdir(exist_ok=True)
            ImageGrab.grab(bbox=(origin.x,origin.y,origin.x+rect.right,origin.y+rect.bottom)).save("snapshots/"+name+".png")
        capture("live-drag-before")
        def drag(x,first,last,grip_drag):
            assert user.GetAncestor(user.WindowFromPoint(W.POINT(x,first)),2)==hwnd,"drag target is obscured"
            assert user.SetCursorPos(x,first)
            time.sleep(.08)
            user.mouse_event(0x0002,0,0,0,0)
            try:
                if grip_drag:
                    until(lambda:geometry().get("dragging"),"grip mouse-down was not delivered",2)
                for n in range(1,11):
                    assert user.SetCursorPos(x,round(first+(last-first)*n/10))
                    time.sleep(.035)
                until(lambda:geometry().get("dragging"),"row drag never started",2)
                time.sleep(.1)
            finally:
                user.mouse_event(0x0004,0,0,0,0)
        try:
            drag(grip,y2,y1,True)
            until(lambda:order()==["BBBBBBBBBBB","AAAAAAAAAAA"],"production grip drag failed")
            capture("live-drag-after")
            drag(title,y1,y2,False)
            until(lambda:order()==["AAAAAAAAAAA","BBBBBBBBBBB"],"production title-row drag failed")
        except Exception:
            print(f"last geometry={geometry()} order={order()}",flush=True)
            capture("live-drag-failure")
            raise
        print("sidecar_production_manual_drag_persistence=PASS")
    finally:
        proc.terminate()
        proc.wait(timeout=8)
