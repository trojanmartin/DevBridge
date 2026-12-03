#!/usr/bin/env python3
"""Render the DevBridge app icon and build a macOS .icns from it."""

from pathlib import Path
import shutil
import subprocess

from PIL import Image, ImageDraw, ImageFilter, ImageFont

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
ICONSET = ASSETS / "DevBridge.iconset"
SIZE = 1024
SCALE = 2
BASE = 832
MARGIN = (SIZE - BASE) // 2


def gradient(size: int, top: tuple[int, int, int], bottom: tuple[int, int, int]) -> Image.Image:
    image = Image.new("RGB", (size, size))
    pixels = image.load()
    for y in range(size):
        mix = y / max(size - 1, 1)
        color = tuple(round(top[i] + (bottom[i] - top[i]) * mix) for i in range(3))
        for x in range(size):
            pixels[x, y] = color
    return image


def main() -> None:
    ASSETS.mkdir(parents=True, exist_ok=True)
    canvas = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))

    # Soft drop shadow behind the rounded tile.
    shadow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).rounded_rectangle(
        (MARGIN, MARGIN + 18, MARGIN + BASE, MARGIN + BASE + 18),
        radius=190,
        fill=(0, 0, 0, 120),
    )
    shadow = shadow.filter(ImageFilter.GaussianBlur(28))
    canvas.alpha_composite(shadow)

    tile = gradient(BASE, (74, 142, 255), (25, 78, 216)).convert("RGBA")
    mask = Image.new("L", (BASE, BASE), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, BASE, BASE), radius=190, fill=255)
    tile.putalpha(mask)
    canvas.alpha_composite(tile, (MARGIN, MARGIN))

    draw = ImageDraw.Draw(canvas)
    draw.rounded_rectangle(
        (MARGIN + 1, MARGIN + 1, MARGIN + BASE - 1, MARGIN + BASE - 1),
        radius=189,
        outline=(255, 255, 255, 46),
        width=3,
    )

    font_path = "/System/Library/Fonts/SFNSRounded.ttf"
    font = ImageFont.truetype(font_path, 560)
    try:
        font.set_variation_by_name("Bold")
    except Exception:
        pass
    text = "D"
    box = draw.textbbox((0, 0), text, font=font)
    x = (SIZE - (box[2] - box[0])) / 2 - box[0]
    y = (SIZE - (box[3] - box[1])) / 2 - box[1] - 10
    draw.text((x + 4, y + 8), text, font=font, fill=(16, 40, 92, 70))
    draw.text((x, y), text, font=font, fill=(255, 255, 255, 255))

    # Three bridge dots echo the DevBridge mark without turning the icon into a wordmark.
    for index in range(3):
        cx = 650 + index * 62
        draw.ellipse((cx - 13, 760 - 13, cx + 13, 760 + 13), fill=(255, 255, 255, 220))

    canvas.save(ASSETS / "icon.png")
    if ICONSET.exists():
        shutil.rmtree(ICONSET)
    ICONSET.mkdir()
    for points in (16, 32, 128, 256, 512):
        for suffix in ("", "@2x"):
            pixels = points * (2 if suffix else 1)
            resized = canvas.resize((pixels, pixels), Image.Resampling.LANCZOS)
            resized.save(ICONSET / f"icon_{points}x{points}{suffix}.png")
    subprocess.run(
        ["iconutil", "-c", "icns", str(ICONSET), "-o", str(ASSETS / "icon.icns")],
        check=True,
    )
    print(ASSETS / "icon.icns")


if __name__ == "__main__":
    main()
