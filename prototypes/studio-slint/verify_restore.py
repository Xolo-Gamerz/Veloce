"""Windows restore regression: compare actual visible client pixels, not an offscreen render."""
import ctypes as C
from ctypes import wintypes as W
from pathlib import Path
import subprocess
import time
from PIL import ImageGrab, ImageChops, ImageStat

user = C.windll.user32
try:
    user.SetProcessDpiAwarenessContext(C.c_void_p(-4))
except Exception:
    pass
user.GetWindowThreadProcessId.argtypes = [W.HWND,C.POINTER(W.DWORD)]
user.IsWindowVisible.argtypes = [W.HWND]
user.IsIconic.argtypes = [W.HWND]
user.ShowWindow.argtypes = [W.HWND,C.c_int]
user.GetClientRect.argtypes = [W.HWND,C.POINTER(W.RECT)]
user.ClientToScreen.argtypes = [W.HWND,C.POINTER(W.POINT)]
user.SetForegroundWindow.argtypes = [W.HWND]
user.SetWindowPos.argtypes = [W.HWND,W.HWND,C.c_int,C.c_int,C.c_int,C.c_int,W.UINT]
CALLBACK = C.WINFUNCTYPE(W.BOOL,W.HWND,W.LPARAM)
user.EnumWindows.argtypes = [CALLBACK,W.LPARAM]

def window_for(pid):
    found=[]
    @CALLBACK
    def visit(hwnd,_):
        owner=W.DWORD()
        user.GetWindowThreadProcessId(hwnd,C.byref(owner))
        if owner.value==pid and user.IsWindowVisible(hwnd):
            found.append(hwnd)
        return True
    user.EnumWindows(visit,0)
    return found[0] if found else None

def until(check, message):
    deadline=time.monotonic()+8
    while time.monotonic()<deadline:
        value=check()
        if value: return value
        time.sleep(.1)
    raise AssertionError(message)

def capture(hwnd):
    rect=W.RECT()
    origin=W.POINT()
    assert user.GetClientRect(hwnd,C.byref(rect))
    assert user.ClientToScreen(hwnd,C.byref(origin))
    assert rect.right>0 and rect.bottom>0
    return ImageGrab.grab(bbox=(origin.x,origin.y,origin.x+rect.right,origin.y+rect.bottom)).convert("RGB")

def region(im):
    # The top-left rail and central background are static and opaque.
    return im.crop((5,70,im.width-10,im.height-95))

proc=subprocess.Popen([str(Path("target/release/veloce-studio-preview.exe").resolve()),"--restore-probe"])
try:
    hwnd=until(lambda:window_for(proc.pid),"preview window did not appear")
    user.SetWindowPos(hwnd,W.HWND(-1),20,20,0,0,0x0001|0x0040)
    user.SetForegroundWindow(hwnd)
    time.sleep(1)
    before=capture(hwnd)
    before.save("snapshots/restore-before.png")
    # Fail if desktop capture is blank or clipped instead of claiming success.
    assert max(abs(a-b) for a,b in zip(before.getpixel((5,72)),(23,24,29)))<=8,"baseline client not visible"
    for cycle in range(3):
        user.ShowWindow(hwnd,6)
        until(lambda:user.IsIconic(hwnd),"window did not minimize")
        time.sleep(.3)
        user.ShowWindow(hwnd,9)
        until(lambda:not user.IsIconic(hwnd),"window did not restore")
        user.SetForegroundWindow(hwnd)
        time.sleep(.65)
        after=capture(hwnd)
        after.save(f"snapshots/restore-{cycle+1}.png")
        assert after.size==before.size,"client size changed after restore"
        diff=ImageStat.Stat(ImageChops.difference(region(before),region(after))).mean
        assert max(diff)<3.0,f"restore {cycle+1}: visible window differs {diff}"
    print("sidecar_native_restore=PASS")
finally:
    proc.terminate()
    proc.wait(timeout=8)
