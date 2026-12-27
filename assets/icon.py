#!/usr/bin/env python3
"""zanzo.ico を作る。残像: 進む三角と、後ろに残る2つの影。"""
from pathlib import Path
from PIL import Image, ImageChops, ImageDraw


def mark(n, front=(255, 255, 255)):
    big = n * 8
    im = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    small = n <= 28
    width = 0.62 if small else 0.52
    for off, alpha in [(0.04, 110), (0.32, 255)] if small else [(0.0, 70), (0.17, 140), (0.34, 255)]:
        x0, y0, y1 = (0.05 + off) * big, 0.12 * big, 0.88 * big
        x1, gap = min(x0 + width * big, 0.97 * big), 0.045 * big
        layer = Image.new("RGBA", im.size, (0, 0, 0, 0))
        ImageDraw.Draw(layer).polygon([(x0, y0), (x1, (y0 + y1) / 2), (x0, y1)], fill=(*(front if alpha == 255 else (255, 255, 255)), alpha))
        hole = Image.new("L", im.size, 255)  # 前の三角が、後ろの影を隠す
        ImageDraw.Draw(hole).polygon([(x0 - gap, y0 - gap * 1.6), (x1 + gap * 1.6, (y0 + y1) / 2), (x0 - gap, y1 + gap * 1.6)], fill=0)
        r, g, b, a = im.split()
        im = Image.alpha_composite(Image.merge("RGBA", (r, g, b, ImageChops.multiply(a, hole))), layer)
    return im.resize((n, n), Image.LANCZOS)


def icon(n, front=(255, 255, 255)):
    big = n * 4
    im = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    ImageDraw.Draw(im).rounded_rectangle((0, 0, big - 1, big - 1), radius=int(big * 0.2), fill=(14, 14, 14, 255))
    im = im.resize((n, n), Image.LANCZOS)
    m = mark(round(n * (0.84 if n <= 32 else 0.66)), front)
    im.alpha_composite(m, ((n - m.width) // 2, (n - m.height) // 2))
    return im


sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
images = [icon(n) for n in sizes]
images[-1].save(Path(__file__).with_name("zanzo.ico"), append_images=images[:-1], sizes=[(n, n) for n in sizes])

# 録画中に、通知領域に出すもの。前の三角だけが水色
sizes = [16, 20, 24, 32, 40, 48]
images = [icon(n, (100, 210, 255)) for n in sizes]
images[-1].save(Path(__file__).with_name("recording.ico"), append_images=images[:-1], sizes=[(n, n) for n in sizes])
