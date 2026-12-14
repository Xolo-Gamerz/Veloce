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

# Exercise actual mouse down/move/up across native row handles in the shown window.
user.SetCursorPos.argtypes = [C.c_int,C.c_int]
user.mouse_event.argtypes = [W.DWORD,W.DWORD,W.DWORD,W.DWORD,C.c_size_t]

with open("snapshots/drag-actions.log","w",encoding="utf-8") as output:
    proc=subprocess.Popen([str(Path("target/release/veloce-studio-preview.exe").resolve()),"--drag-probe"],stdout=output,stderr=output)
    try:
        hwnd=until(lambda:window_for(proc.pid),"drag window did not appear")
        user.SetWindowPos(hwnd,W.HWND(-1),20,20,0,0,0x0001|0x0040)
        user.SetForegroundWindow(hwnd)
        time.sleep(.8)
        before=capture(hwnd)
        before.save("snapshots/drag-before.png")
        assert before.size==(820,600),f"drag probe unexpected size: {before.size}"
        origin=W.POINT()
        assert user.ClientToScreen(hwnd,C.byref(origin))
        # At 820px: rail 186 + padding 18 + handle x4 + center 13.
        # Row top: 58 header +22 padding +238 queue content =318.
        x=origin.x+217
        top=origin.y+349
        bottom=top+130
        def drag(y1,y2):
            user.SetCursorPos(x,y1)
            time.sleep(.08)
            user.mouse_event(0x0002,0,0,0,0)
            time.sleep(.15)
            for i in range(1,11):
                user.SetCursorPos(x,round(y1+(y2-y1)*i/10))
                time.sleep(.025)
            user.mouse_event(0x0004,0,0,0,0)
            time.sleep(.2)
        def logged(order):
            return "preview_drag_order="+order in Path("snapshots/drag-actions.log").read_text(encoding="utf-8",errors="replace")
        drag(bottom,top)
        until(lambda:logged("[3, 1, 2]"),"drag third to first did not reorder")
        capture(hwnd).save("snapshots/drag-after.png")
        drag(top,bottom)
        until(lambda:logged("[1, 2, 3]"),"drag first to third did not restore order")
        print("sidecar_native_drag=PASS")
    finally:
        proc.terminate()
        proc.wait(timeout=8)
