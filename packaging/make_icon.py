"""Render the original geometric Veloce mark to a multi-resolution Windows ICO."""
from pathlib import Path
from PIL import Image, ImageDraw
N=1024
im=Image.new("RGBA",(N,N))
d=ImageDraw.Draw(im)
def poly(points, fill):
    d.polygon([(x*4,y*4) for x,y in points],fill=fill)
d.rounded_rectangle((32,32,992,992), radius=212, fill="#242131")
poly([(43,61),(82,61),(128,151),(174,61),(213,61),(145,195),(111,195)],"#cdbcff")
poly([(111,69),(148,91),(111,113)],"#f6f0ff")
out=Path(__file__).resolve().parent
im=im.resize((256,256),Image.Resampling.LANCZOS)
im.save(out/"veloce.png")
im.save(out/"veloce.ico", sizes=[(16,16),(20,20),(24,24),(32,32),(40,40),(48,48),(64,64),(128,128),(256,256)])
