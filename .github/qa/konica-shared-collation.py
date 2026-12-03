"""Read the numbered acceptance fixture's vector IDs and separate device copy directives."""

import json
from pathlib import Path
import re
import sys

from PIL import Image


def qty_one(source):
    raw = source.read_bytes()
    enter = re.search(rb"(?im)@PJL\s+ENTER\s+LANGUAGE\s*=", raw)
    if not enter:
        raise ValueError(f"Missing PJL language boundary in {source}")
    header = raw[:enter.start()]
    changed = re.sub(rb"(?im)(@PJL[ \t]+SET[ \t]+QTY[ \t]*=[ \t]*)\d+", rb"\g<1>1", header)
    return changed + raw[enter.start():]


if sys.argv[1:] == ["--prepare-qty-probe"]:
    target = Path("qty-one")
    target.mkdir()
    for source in Path("captures").glob("*.prn"):
        (target / source.name).write_bytes(qty_one(source))
    raise SystemExit(0)


def page_id(path):
    with Image.open(path) as source:
        image = source.convert("L")
    assert abs(image.width - 1224) <= 4 and abs(image.height - 1584) <= 4, path

    def dark(x, y):
        return image.getpixel((x, y)) < 100

    # Find the seven registration boxes together. Allow a small printer-origin offset.
    slots = [2 * (210 + 32 * bit) for bit in range(7)]
    offsets = [(abs(dx) + abs(dy), dx, dy) for dx in range(-24, 25, 2) for dy in range(-24, 25, 2)]
    for _, dx, dy in sorted(offsets):
        if all(dark(x + dx, 354 + dy) for x in slots):
            return sum(1 << bit for bit, x in enumerate(slots) if dark(x + dx, 414 + dy))
    raise ValueError(f"Missing vector page-ID registration boxes in {path}")


results = {}
for raw in sorted(Path("captures").glob("*.prn")):
    views = {}
    for variant in ("captures", "qty-one"):
        pages = sorted((Path("decoded") / variant).glob(f"{raw.stem}-*.png"), key=lambda path: int(path.stem.rsplit("-", 1)[-1]))
        if not pages:
            raise ValueError(f"Missing decoded {variant} pages for {raw.stem}")
        views[variant] = [page_id(path) for path in pages]
    commands = re.findall(rb"(?im)@PJL\s+SET\s+(?:COPIES|QTY|COLLATE)\s*=[^\r\n]+", raw.read_bytes())
    results[raw.stem] = {"page_ids": views["captures"], "page_ids_with_header_qty_one": views["qty-one"], "pjl": [line.decode("ascii") for line in commands]}

Path("decoded/measurements.json").write_text(json.dumps(results, indent=2), encoding="utf-8")
print(json.dumps(results, indent=2))
if len(results) != 4:
    raise SystemExit("Expected both copy orders from each binary")
