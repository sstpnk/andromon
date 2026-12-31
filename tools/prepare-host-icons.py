"""Export the pinned, unmodified Tabler SVGs for native Windows rendering.

Developer tool only: resvg-py==0.6.0 and Pillow. No renderer ships in the EXE.
Run with PYTHONPATH=host/vendor/icon-tools if using the local renderer install.
"""
from io import BytesIO
from itertools import groupby
from pathlib import Path
import hashlib
import json
import struct

from PIL import Image, ImageDraw, ImageFont
import resvg_py

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "assets/icons/tabler"
SIZES = (20, 25, 30, 35, 40, 45, 50, 60, 80, 100)
manifest = json.loads((ASSETS / "manifest.json").read_text(encoding="utf-8-sig"))
# The shared source collection also contains Android-only icons. Keep the native
# atlas order aligned with host/app/src/ui/icons.rs instead of expanding it.
host_names = ("device-tablet-down", "sun", "moon", "device-desktop-check", "network",
              "wifi", "wifi-off", "usb", "devices", "chevron-down")
entries = {icon["name"]: icon for icon in manifest["icons"]}
icons = [entries[name] for name in host_names]
encoded = []
previews = []
for icon in icons:
    source = ASSETS / (icon["name"] + ".svg")
    assert hashlib.sha256(source.read_bytes()).hexdigest() == icon["sha256"], source
    for size in SIZES:
        png = resvg_py.svg_to_bytes(svg_path=str(source), width=size, height=size,
                                    skip_system_fonts=True)
        image = Image.open(BytesIO(png)).convert("RGBA")
        assert image.size == (size, size)
        alpha = image.getchannel("A").tobytes()
        data = bytearray()
        for value, group in groupby(alpha):
            count = sum(1 for _ in group)
            while count:
                run = min(count, 255)
                data.extend((run, value))
                count -= run
        encoded.append(data)
        if size == 40:
            previews.append(image.getchannel("A"))

header = b"ATBI" + bytes((1, len(icons), len(SIZES), 0))
header += struct.pack("<" + "H" * len(SIZES), *SIZES)
offset = len(header) + len(encoded) * 8
index = bytearray()
for data in encoded:
    index.extend(struct.pack("<II", offset, len(data)))
    offset += len(data)
(ASSETS / "atlas.bin").write_bytes(header + index + b"".join(encoded))

# Review the actual exports on both theme backgrounds, without changing SVG geometry.
sheet = Image.new("RGB", (900, 260))
draw = ImageDraw.Draw(sheet)
font_path = Path("C:/Windows/Fonts/segoeui.ttf")
font = ImageFont.truetype(str(font_path), 12)
for row, (background, foreground) in enumerate((("#262a30", "#e8ebef"), ("#ffffff", "#1c2128"))):
    draw.rectangle((0, row * 130, 900, (row + 1) * 130), fill=background)
    for column, (icon, alpha) in enumerate(zip(icons, previews)):
        x, y = column * 90, row * 130
        glyph = Image.new("RGBA", alpha.size, foreground)
        sheet.paste(glyph, (x + 25, y + 22), alpha)
        label = icon["name"].replace("device-", "").replace("-", "\n")
        draw.multiline_text((x + 45, y + 78), label, font=font, fill=foreground,
                            anchor="ma", align="center")
sheet.save(ROOT / "dist/tabler-icons-preview.png")
print(f"Exported {len(icons)} icons at {SIZES}; atlas {offset} bytes")
