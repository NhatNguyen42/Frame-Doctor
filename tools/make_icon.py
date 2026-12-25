"""Draws the app icon: a heartbeat, which is what a frame time chart with one stutter looks like."""
import sys
from pathlib import Path

from PIL import Image, ImageDraw

OUT = Path(__file__).resolve().parent.parent / "crates/fd-app/assets"
BACK = (35, 112, 205, 255)
LINE = (255, 255, 255, 255)
# The same shape as `logo` in parts.rs, in a square of 24 units around the middle.
SHAPE = [(-11, 2), (-5, 2), (-2, -8), (2, 9), (5, 2), (11, 2)]


def draw(size: int) -> Image.Image:
    k = 8
    n = size * k
    im = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle([0, 0, n - 1, n - 1], radius=n * 0.23, fill=BACK)
    # Small sizes need a bolder and simpler line.
    scale = n / 24 * (0.78 if size > 32 else 0.80)
    width = scale * (2.4 if size > 48 else 2.9 if size > 20 else 3.3)
    pts = [(n / 2 + x * scale, n / 2 + y * scale) for x, y in SHAPE]
    d.line(pts, fill=LINE, width=round(width), joint="curve")
    r = width / 2
    for x, y in (pts[0], pts[-1]):
        d.ellipse([x - r, y - r, x + r, y + r], fill=LINE)
    return im.resize((size, size), Image.LANCZOS)


sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
OUT.mkdir(parents=True, exist_ok=True)
pics = [draw(s) for s in sizes]
pics[-1].save(OUT / "icon.png")
pics[-1].save(OUT / "icon.ico", format="ICO", append_images=pics[:-1], sizes=[(s, s) for s in sizes])
sheet = Image.new("RGBA", (sum(sizes) + 10 * len(sizes), 266), (23, 27, 34, 255))
x = 5
for p in pics:
    sheet.paste(p, (x, 5), p)
    x += p.width + 10
if len(sys.argv) > 1:
    sheet.save(sys.argv[1])
