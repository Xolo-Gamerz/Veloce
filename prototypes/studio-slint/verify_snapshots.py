"""Render landmarks from the approved SIDECAR CSS. Native software screenshots."""
from pathlib import Path
from PIL import Image

RAIL = (23,24,29)
BG = (17,18,22)
DOCK = (26,28,34)
ACCENT = (212,198,255)
SELECTION = (52,44,69)
RED = (255,98,123)
TEXT = (241,238,233)

def close(a,b,tol=5):
    return max(abs(x-y) for x,y in zip(a,b)) <= tol

def check(im,x,y,target,label):
    actual=im.getpixel((x,y))
    assert close(actual,target),f"{label} ({x},{y}): expected {target}, got {actual}"

def has(im,box,target,count,label):
    matches=sum(close(p,target) for p in im.crop(box).getdata())
    assert matches>=count,f"{label}: {matches} pixels; need {count}"

def verify(name,width,height):
    path=Path("snapshots")/f"{name}.ppm"
    im=Image.open(path).convert("RGB")
    im.save(path.with_suffix(".png"))
    assert im.size==(width,height),(name,im.size)
    rail=186 if width<=900 else 210
    side=278 if width>=1120 else 0
    main=width-rail-side
    content=min(980,main-2*(18 if width<=900 else 24))
    start=rail+(main-content)//2
    for x,y,c,label in [(width-90,5,RAIL,"header"),(4,72,RAIL,"rail"),(4,height-103,RAIL,"rail bottom"),(rail+4,72,BG,"main gutter"),(width-8,height-8,DOCK,"dock")]:
        check(im,x,y,c,f"{name} {label}")
    if side:
        check(im,width-5,72,RAIL,"sidecar starts below header")
        check(im,width-5,height-103,RAIL,"sidecar reaches dock")
        has(im,(width-265,92,width-60,126),TEXT,10,"on deck heading")
    brand_box = (17,14,47,44)
    if name in ("empty-home","empty-playlists","detail","focus","liked"):
        # Production SVG: dark rounded tile, lavender V and pale play triangle.
        # Keep independent color landmarks so a missing or blank image fails.
        has(im,brand_box,(36,33,49),150,"live brand tile")
        has(im,brand_box,(205,188,255),60,"live brand V")
        has(im,brand_box,(246,240,255),5,"live brand play mark")
    else:
        has(im,brand_box,ACCENT,100,"preview brand icon")
    has(im,(57,0,179,36),TEXT,12,"brand wordmark")
    has(im,(width//2-25,height-56,width//2+25,height-10),ACCENT,180,"centered playback button")
    active={"home":90,"search":130,"albums":278,"playlists":318,"narrow":90,"empty-home":90,"empty-playlists":318,"detail":318,"focus":170,"wide":90,"liked":238}.get(name)
    if active is not None:
        has(im,(10,active,rail-10,active+37),SELECTION,100,f"{name} active rail")
    if name in ("search","albums","playlists","empty-playlists"):
        has(im,(start,80,start+min(450,content),126),TEXT,20,f"{name} page title")
    if name in ("home","narrow","empty-home","wide"):
        has(im,(start,97,start+min(550,content),157),TEXT,20,"listening room title")
        check(im,start+25,170,(39,35,46),"stage padding")
        has(im,(start+content-75,338,start+content-13,354),(151,153,165),6,"V / 01 footer visible")
        has(im,(start+5,80+82+36,start+min(450,content),80+82+90),TEXT,20,"stage title")
        if width>1600:
            check(im,rail+8,170,BG,"capped central content")
    if name=="liked":
        has(im,(0,height-64,width//2-100,height-5),RED,40,"filled heart on dock")
    if name=="empty-playlists":
        has(im,(start,162,start+146,202),ACCENT,100,"new playlist button")
        check(im,start+40,228,BG,"gap below creation action")
        has(im,(start+60,246,start+350,307),TEXT,10,"empty playlist card")
    if name=="detail":
        has(im,(start+145,114,start+int(content),174),TEXT,10,"liner title")
    print(f"sidecar_render={name}:PASS")

for spec in (("home",1240,780),("search",1240,780),("albums",1240,780),("playlists",1240,780),("narrow",820,600),("empty-home",1240,780),("empty-playlists",1240,780),("detail",1240,780),("focus",1240,780),("wide",1920,900),("liked",1240,780)):
    verify(*spec)
