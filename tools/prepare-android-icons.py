"""Convert the pinned Tabler outline SVG geometry to Android vector resources."""
import hashlib
import json
from pathlib import Path
import xml.etree.ElementTree as ET
from xml.sax.saxutils import quoteattr

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "assets/icons/tabler"
DESTINATION = ROOT / "android/app/src/main/res/drawable"
NAMES = ("devices", "device-desktop-check", "wifi", "wifi-off", "usb", "sun", "moon",
         "settings", "refresh", "arrow-right", "chevron-right", "chevron-down", "x",
         "menu-2", "keyboard", "mouse", "player-stop", "shield-check", "trash", "rotate", "hand-move", "network")


def path_data(node):
    tag = node.tag.rsplit("}", 1)[-1]
    a = node.attrib
    if tag == "path":
        return a["d"]
    if tag == "line":
        return f'M{a["x1"]},{a["y1"]} L{a["x2"]},{a["y2"]}'
    if tag == "circle":
        x, y, r = (float(a[key]) for key in ("cx", "cy", "r"))
        return f'M{x-r:g},{y:g} a{r:g},{r:g} 0 1,0 {2*r:g},0 a{r:g},{r:g} 0 1,0 {-2*r:g},0'
    if tag == "rect":
        x, y = float(a.get("x", 0)), float(a.get("y", 0))
        w, h = float(a["width"]), float(a["height"])
        r = float(a.get("rx", 0))
        return (f'M{x+r:g},{y:g} H{x+w-r:g} Q{x+w:g},{y:g} {x+w:g},{y+r:g} '
                f'V{y+h-r:g} Q{x+w:g},{y+h:g} {x+w-r:g},{y+h:g} H{x+r:g} '
                f'Q{x:g},{y+h:g} {x:g},{y+h-r:g} V{y+r:g} Q{x:g},{y:g} {x+r:g},{y:g} Z')
    raise ValueError(f"Unsupported SVG element: {tag}")


manifest = json.loads((SOURCE / "manifest.json").read_text(encoding="utf-8-sig"))
entries = {entry["name"]: entry for entry in manifest["icons"]}
for name in NAMES:
    raw = (SOURCE / f"{name}.svg").read_bytes()
    if hashlib.sha256(raw).hexdigest() != entries[name]["sha256"]:
        raise ValueError(f"Source digest mismatch: {name}")
    svg = ET.fromstring(raw)
    if svg.attrib.get("viewBox") != "0 0 24 24":
        raise ValueError(f"Unexpected viewport: {name}")
    paths = []
    for node in svg:
        if node.attrib.get("stroke") == "none":
            continue
        data = quoteattr(path_data(node))
        paths.append(f'    <path android:pathData={data} android:fillColor="@android:color/transparent" '
                     'android:strokeColor="@android:color/white" android:strokeWidth="1.75" '
                     'android:strokeLineCap="round" android:strokeLineJoin="round" />')
    xml = ('<!-- Tabler Icons, MIT; pinned sources in assets/icons/tabler/manifest.json. -->\n'
           '<vector xmlns:android="http://schemas.android.com/apk/res/android"\n'
           '    android:width="24dp" android:height="24dp" android:viewportWidth="24" android:viewportHeight="24">\n'
           + "\n".join(paths) + '\n</vector>\n')
    (DESTINATION / f'ic_{name.replace("-", "_")}.xml').write_text(xml, encoding="utf-8")
print(f"Generated {len(NAMES)} Android vectors from verified Tabler SVGs.")
