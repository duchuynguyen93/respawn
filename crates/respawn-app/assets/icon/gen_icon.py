#!/usr/bin/env python3
"""Regenerates respawn.ico (and a 512 px preview png): an accent rounded square with a dark
Play triangle, per docs/DESIGN. Needs Pillow. Run from this folder: python3 gen_icon.py"""
from PIL import Image, ImageDraw

ACCENT = (0xFF, 0x5A, 0x36, 255)
DARK = (0x14, 0x15, 0x19, 255)
S = 1024  # drawn large, then scaled down for smooth edges


def render() -> Image.Image:
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    pad = int(S * 0.04)
    d.rounded_rectangle((pad, pad, S - pad, S - pad), radius=int(S * 0.22), fill=ACCENT)
    # Play triangle, optically centred (nudged right of the geometric centre).
    h = S * 0.42
    w = h * 0.9
    cx, cy = S * 0.5 + w * 0.08, S * 0.5
    d.polygon(
        [(cx - w / 2, cy - h / 2), (cx - w / 2, cy + h / 2), (cx + w / 2, cy)], fill=DARK
    )
    return img


big = render()
sizes = [16, 24, 32, 48, 64, 128, 256]
big.save("respawn.ico", sizes=[(s, s) for s in sizes])
big.resize((512, 512), Image.LANCZOS).save("respawn.png")
