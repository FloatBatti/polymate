#!/usr/bin/env python3
"""Rasterizes the app icon on any system, without AppKit: the same design as
icon.svg (generate.py), drawn with Pillow, written as icon-1024.png,
icon-512.png, icon.ico and AppIcon.icns.

Usage: python packaging/icons/render.py   (after generate.py; needs Pillow)
"""

import math
import pathlib
import subprocess
import sys

from PIL import Image, ImageDraw

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import generate  # noqa: E402

SCALE = 2  # supersampling for smooth edges
C = generate.CANVAS * SCALE


def hex_rgb(value):
    value = value.lstrip("#")
    return tuple(int(value[i : i + 2], 16) for i in (0, 2, 4))


def lerp(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def ramp(stops, t):
    for (t0, c0), (t1, c1) in zip(stops, stops[1:]):
        if t <= t1:
            return lerp(c0, c1, 0 if t1 == t0 else (t - t0) / (t1 - t0))
    return stops[-1][1]


def squircle(half, dy=0.0):
    cx, cy = C / 2, C / 2 + dy * SCALE
    half *= SCALE
    points = []
    for i in range(720):
        t = 2 * math.pi * i / 720
        c, s = math.cos(t), math.sin(t)
        points.append(
            (
                cx + half * math.copysign(abs(c) ** (2 / generate.SQUIRCLE_N), c),
                cy + half * math.copysign(abs(s) ** (2 / generate.SQUIRCLE_N), s),
            )
        )
    return points


def vertical(stops, height, top=0):
    """A C-wide image whose rows follow `stops` from `top` over `height` px."""
    image = Image.new("RGB", (1, C))
    for y in range(C):
        t = min(max((y - top) / height, 0), 1)
        image.putpixel((0, y), ramp(stops, t))
    return image.resize((C, C))


def draw():
    canvas = Image.new("RGBA", (C, C), (0, 0, 0, 0))

    shadow = Image.new("RGBA", (C, C), (0, 0, 0, 0))
    for k in range(10):
        layer = Image.new("L", (C, C), 0)
        ImageDraw.Draw(layer).polygon(squircle(generate.BODY / 2 + k * 1.6, 3 + k * 1.8), fill=7)
        shadow = Image.alpha_composite(shadow, Image.merge("RGBA", (*[Image.new("L", (C, C), 0)] * 3, layer)))
    canvas = Image.alpha_composite(canvas, shadow)

    body_mask = Image.new("L", (C, C), 0)
    ImageDraw.Draw(body_mask).polygon(squircle(generate.BODY / 2), fill=255)
    plum = [(0, hex_rgb("#1a1233")), (0.55, hex_rgb("#0d0a1c")), (1, hex_rgb("#06050d"))]
    body = vertical(plum, C).convert("RGBA")

    dots = generate.rose_dots()
    min_x, max_x = min(x for x, _ in dots), max(x for x, _ in dots)
    min_y, max_y = min(y for _, y in dots), max(y for _, y in dots)
    pitch, dot = generate.PITCH, generate.DOT
    width = (max_x - min_x) * pitch + dot
    height = (max_y - min_y) * pitch + dot
    ox = (generate.CANVAS - width) / 2 - min_x * pitch
    oy = (generate.CANVAS - height) / 2 - min_y * pitch - 8
    top = oy + min_y * pitch

    bloom = Image.new("RGBA", (C, C), (0, 0, 0, 0))
    violet = hex_rgb("#c084fc")
    cy = (top + height * 0.3) * SCALE
    radius = 380 * SCALE
    pixels = bloom.load()
    for y in range(0, C, 2):
        for x in range(0, C, 2):
            d = math.hypot(x - C / 2, y - cy) / radius
            if d < 1:
                alpha = 0.38 + (0.08 - 0.38) * d / 0.55 if d < 0.55 else 0.08 * (1 - (d - 0.55) / 0.45)
                value = (*violet, round(alpha * 255))
                for dx in (0, 1):
                    for dy in (0, 1):
                        pixels[x + dx, y + dy] = value
    body = Image.alpha_composite(body, bloom)
    sheen = Image.new("RGBA", (C, C), (255, 255, 255, 0))
    sheen.putalpha(vertical([(0, (26, 26, 26)), (0.45, (0, 0, 0)), (1, (0, 0, 0))], C).convert("L"))
    body = Image.alpha_composite(body, sheen)
    canvas.paste(body, (0, 0), body_mask)

    petal = [(0, hex_rgb("#e9d5ff")), (0.35, hex_rgb("#c084fc")), (1, hex_rgb("#38d6ee"))]
    fill = vertical(petal, height * SCALE, top * SCALE).convert("RGBA")
    mask = Image.new("L", (C, C), 0)
    pen = ImageDraw.Draw(mask)
    for x, y in dots:
        x0, y0 = (ox + x * pitch) * SCALE, (oy + y * pitch) * SCALE
        pen.rounded_rectangle((x0, y0, x0 + dot * SCALE, y0 + dot * SCALE), radius=1.6 * SCALE, fill=255)
    canvas.paste(fill, (0, 0), mask)
    return canvas.resize((generate.CANVAS, generate.CANVAS), Image.LANCZOS)


def main():
    icon = draw()
    icon.save(HERE / "icon-1024.png")
    icon.resize((512, 512), Image.LANCZOS).save(HERE / "icon-512.png")
    sizes = [16, 24, 32, 48, 64, 128, 256]
    work = HERE / ".render"
    work.mkdir(exist_ok=True)
    pngs = []
    for size in sizes:
        path = work / f"{size}.png"
        icon.resize((size, size), Image.LANCZOS).save(path)
        pngs.append(str(path))
    subprocess.run([sys.executable, str(HERE / "ico.py"), str(HERE / "icon.ico"), *pngs], check=True)
    icon.save(HERE / "AppIcon.icns")
    for path in pngs:
        pathlib.Path(path).unlink()
    work.rmdir()
    print("icons written to packaging/icons")


if __name__ == "__main__":
    main()
