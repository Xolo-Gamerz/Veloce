"""Reject displaced UI panels and missing landmarks in actual renderer output."""
from pathlib import Path
from PIL import Image

RAIL = (20, 22, 27)
BG = (16, 17, 20)
DOCK = (25, 27, 33)
ACCENT = (197, 184, 255)
SELECTION = (48, 42, 67)

def close(a, b, tol=5):
    return max(abs(x-y) for x,y in zip(a,b)) <= tol

def check_color(im, x, y, target, label):
    actual = im.getpixel((x,y))
    assert close(actual, target), f"{label} ({x},{y}): expected {target}, got {actual}"

def has_color(im, box, target, count, label):
    matches = sum(close(p,target) for p in im.crop(box).getdata())
    assert matches >= count, f"{label}: {matches} pixels; need {count}"

def verify(name, width, height):
    p = Path("snapshots") / f"{name}.ppm"
    im = Image.open(p).convert("RGB")
    im.save(p.with_suffix(".png"))
    assert im.size == (width,height), (name,im.size)
    rail = 66 if width < 900 else 206
    side = 292 if width >= 900 else 0
    # Interior points deliberately avoid text, borders and scrolling content.
    for x,y,c,label in [
        (width-90, 12, RAIL, "top bar"),
        (8, 72, RAIL, "left rail top"),
        (8, height-115, RAIL, "left rail bottom"),
        (rail+8, 72, BG, "main begins below bar"),
        (width//2, height-100, DOCK, "footer begins at bottom"),
        (width-8, height-8, DOCK, "footer extends to right edge"),
    ]:
        check_color(im,x,y,c,f"{name} {label}")
    if side:
        check_color(im,width-8,72,RAIL,f"{name} drawer top")
        check_color(im,width-8,height-115,RAIL,f"{name} drawer bottom")
    has_color(im,(18,10,48,43),ACCENT,100,f"{name} logo at top")
    has_color(im,(width//2-50,height-95,width//2+50,height-35),ACCENT,250,f"{name} centered play button")
    # The active navigation pill must appear inside the rail.
    active_y={"home":105,"search":153,"albums":293,"playlists":341,"narrow":105,"empty-home":105,"empty-playlists":341}[name]
    has_color(im,(13,active_y,rail-13,active_y+43),SELECTION,100,f"{name} active navigation")
    if name in ("home","narrow","empty-home"):
        # First cover inside the hero; look for the fixture's opaque disc center.
        has_color(im,(rail+44,160,rail+186,302),(231,221,253),20,f"{name} hero artwork")
    # Text may be entirely clipped if a fixed box is shorter than the font's
    # actual line height. Check the real foreground pixels, not just geometry.
    if name == "home":
        has_color(im, (230, 572, 393, 596), (243,241,248), 8, "quick-pick title")
    if name != "narrow":
        has_color(im, (1013, 532, 1190, 555), (243,241,248), 8, f"{name} queue title")
    if name == "empty-home":
        # Section card ends at y=481; next heading begins at y=520.
        check_color(im, 900, 450, (27,29,36), "quick picks empty card")
        check_color(im, 900, 500, BG, "gap after quick picks")
        has_color(im, (230,520,600,550), (243,241,248), 8, "recently played heading")
    if name == "empty-playlists":
        check_color(im, 500, 190, (27,29,36), "playlist creation form")
        check_color(im, 500, 226, BG, "gap below creation form")
        check_color(im, 900, 275, (27,29,36), "playlist empty card")
        has_color(im, (304,251,640,288), (243,241,248), 8, "empty playlist title")
    print(f"studio_render={name}:PASS")

for spec in (("home",1240,780),("search",1240,780),("albums",1240,780),("playlists",1240,780),("narrow",820,600),("empty-home",1240,780),("empty-playlists",1240,780)):
    verify(*spec)
