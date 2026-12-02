# /// script
# requires-python = ">=3.12"
# dependencies = ["pillow"]
# ///
"""Draws hon.icns: "hon" in Figtree Black, the dark look's accent on its background.

uv run packaging/macos/icon.py
"""

import subprocess
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).parent
FONT = HERE / "../../crates/hon-gui/assets/fonts/Figtree-Black.ttf"
BG = "#0d0d10"
ACCENT = "#ffd23f"


def draw(size: int) -> Image.Image:
    # Apple's grid: an 824px rounded square on a 1024px canvas.
    scale = size / 1024
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    inset = 100 * scale
    d.rounded_rectangle(
        (inset, inset, size - inset, size - inset), radius=185 * scale, fill=BG
    )
    font = ImageFont.truetype(str(FONT), round(330 * scale))
    d.text((size / 2, size / 2), "hon", font=font, fill=ACCENT, anchor="mm")
    return img


def main() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        iconset = Path(tmp) / "hon.iconset"
        iconset.mkdir()
        for points in (16, 32, 128, 256, 512):
            draw(points).save(iconset / f"icon_{points}x{points}.png")
            draw(points * 2).save(iconset / f"icon_{points}x{points}@2x.png")
        subprocess.run(
            ["iconutil", "-c", "icns", str(iconset), "-o", str(HERE / "hon.icns")],
            check=True,
        )


if __name__ == "__main__":
    main()
