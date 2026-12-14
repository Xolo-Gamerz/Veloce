"""Native keyboard regression against the production Windows executable."""
import ctypes as C
from ctypes import wintypes as W
import json, math, struct, subprocess, tempfile, time, wave
from pathlib import Path

user = C.windll.user32
try:
    user.SetProcessDpiAwarenessContext(C.c_void_p(-4))
except Exception:
    pass
CALLBACK = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
user.EnumWindows.argtypes = [CALLBACK, W.LPARAM]
user.GetWindowThreadProcessId.argtypes = [W.HWND, C.POINTER(W.DWORD)]
user.IsWindowVisible.argtypes = [W.HWND]
user.GetClientRect.argtypes = [W.HWND, C.POINTER(W.RECT)]
user.SetWindowPos.argtypes = [W.HWND,W.HWND,C.c_int,C.c_int,C.c_int,C.c_int,W.UINT]
user.SetForegroundWindow.argtypes = [W.HWND]
user.GetForegroundWindow.restype = W.HWND
user.ClientToScreen.argtypes = [W.HWND,C.POINTER(W.POINT)]
user.SetCursorPos.argtypes = [C.c_int,C.c_int]
user.mouse_event.argtypes = [W.DWORD,W.DWORD,W.DWORD,W.DWORD,C.c_size_t]
user.keybd_event.argtypes = [C.c_ubyte,C.c_ubyte,W.DWORD,C.c_size_t]

def until(check, message):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(.08)
    raise AssertionError(message)

def window_for(pid):
    windows = []
    @CALLBACK
    def visit(hwnd, _):
        owner = W.DWORD()
        user.GetWindowThreadProcessId(hwnd,C.byref(owner))
        if owner.value == pid and user.IsWindowVisible(hwnd):
            rect = W.RECT()
            if user.GetClientRect(hwnd, C.byref(rect)) and rect.right > 0 and rect.bottom > 0:
                windows.append(hwnd)
        return True
    user.EnumWindows(visit,0)
    return windows[0] if windows else None

def tap(key, control=False):
    if control:
        user.keybd_event(0x11,0,0,0)
    user.keybd_event(key,0,0,0)
    time.sleep(.05)
    user.keybd_event(key,0,2,0)
    if control:
        user.keybd_event(0x11,0,2,0)
    time.sleep(.15)

with tempfile.TemporaryDirectory() as tmp:
    path=Path(tmp)
    audio=path/"fixture.wav"
    report=path/"state.json"
    with wave.open(str(audio),"wb") as f:
        f.setparams((1,2,44100,0,"NONE","not compressed"))
        second=b"".join(struct.pack("<h",int(7000*math.sin(2*math.pi*440*i/44100))) for i in range(44100))
        f.writeframes(second*30)
    proc=subprocess.Popen([str(Path("target/release/veloce.exe").resolve()),"studio-keyboard-probe",str(audio),str(report)])
    try:
        hwnd=until(lambda:window_for(proc.pid),"keyboard window missing")
        user.SetWindowPos(hwnd,W.HWND(-1),20,20,0,0,0x0001|0x0040)
        user.SetForegroundWindow(hwnd)
        until(lambda:user.GetForegroundWindow()==hwnd,"keyboard window not foreground")
        def state():
            try: return json.loads(report.read_text(encoding="utf-8"))
            except (FileNotFoundError, PermissionError, json.JSONDecodeError): return {}
        def expect(test,message):
            return until(lambda: (s if (s:=state()) and test(s) else None),message+"; last="+str(state()))
        expect(lambda s:not s["playing"] and s["queue"]==1,"initial paused track")
        tap(0x20)
        expect(lambda s:s["playing"] and s["position"]>0,"Space did not play")
        tap(0x20)
        paused=expect(lambda s:not s["playing"],"Space did not pause")
        tap(0x27)
        expect(lambda s:s["position"]>=paused["position"]+4000,"Right did not seek forward")
        tap(0x25)
        expect(lambda s:s["position"]<paused["position"]+1500,"Left did not seek back")
        tap(0x26)
        expect(lambda s:abs(s["volume"]-.85)<.011,"Up did not raise volume")
        tap(0x28)
        expect(lambda s:abs(s["volume"]-.8)<.011,"Down did not lower volume")
        tap(ord("M"))
        expect(lambda s:s["volume"]==0,"mute failed")
        tap(ord("M"))
        expect(lambda s:abs(s["volume"]-.8)<.011,"unmute failed")
        tap(ord("S"))
        expect(lambda s:s["shuffle"],"shuffle failed")
        tap(ord("R"))
        expect(lambda s:s["repeat"]==1,"repeat failed")
        tap(ord("R"))
        tap(ord("R"))
        expect(lambda s:s["repeat"]==0,"repeat reset failed")
        tap(ord("K"),control=True)
        expect(lambda s:s["search_focused"],"Ctrl+K did not focus search")
        tap(ord("A"))
        tap(0x20)
        tap(ord("B"))
        expect(lambda s:s["query"].lower()=="a b" and not s["playing"],"Space was stolen from text input")
        tap(0x25)
        tap(ord("C"))
        expect(lambda s:s["query"].lower()=="a cb" and not s["playing"],"Left was stolen from text input")
        tap(0x1B)
        expect(lambda s:not s["search_focused"] and not s["suggestions"],"Escape did not dismiss search")
        tap(0x20)
        expect(lambda s:s["playing"],"Space after search dismissal failed")
        tap(0x27,control=True)
        expect(lambda s:s["queue"]==0 and s["history"]>=1,"Ctrl+Right did not advance")
        print("sidecar_native_keyboard_text_focus=PASS")
    finally:
        proc.terminate()
        proc.wait(timeout=8)
