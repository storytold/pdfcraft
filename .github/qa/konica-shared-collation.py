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
    if image.getextrema()[0] >= 240:
        return 0
    raise ValueError(f"Missing vector page-ID registration boxes in {path}")


results = {}
for raw in sorted(Path("captures").glob("*.prn")):
    views = {}
    for variant in ("captures", "qty-one"):
        filename = re.compile(rf"{re.escape(raw.stem)}-(\d+)\.png")
        pages = sorted(
            (path for path in (Path("decoded") / variant).glob("*.png") if filename.fullmatch(path.name)),
            key=lambda path: int(path.stem.rsplit("-", 1)[-1]),
        )
        if not pages:
            raise ValueError(f"Missing decoded {variant} pages for {raw.stem}")
        views[variant] = [page_id(path) for path in pages]
    commands = re.findall(rb"(?im)@PJL\s+SET\s+(?:COPIES|QTY|COLLATE|DUPLEX|BINDING|MEDIATYPE|MEDIAPREPRINTED)\s*=[^\r\n]+", raw.read_bytes())
    results[raw.stem] = {"page_ids": views["captures"], "page_ids_with_header_qty_one": views["qty-one"], "pjl": [line.decode("ascii") for line in commands]}

Path("decoded/measurements.json").write_text(json.dumps(results, indent=2), encoding="utf-8")
print(json.dumps(results, indent=2))
if Path("captures/settings-evidence.json").exists():
    expected = {
        "single": [1, 2, 3, 4],
        "collated": [1, 2, 3, 4] * 2,
        "uncollated": [1, 1, 2, 2, 3, 3, 4, 4],
        "single-properties": [1, 2, 3, 4],
        "uncollated-properties": [1, 1, 2, 2, 3, 3, 4, 4],
    }
    if sys.argv[1:] != ["--first-candidate"]:
        expected["one-page-uncollated"] = [3, 3]
    if not Path("captures/duplex-unavailable.txt").exists():
        expected["duplex-default"] = [1, 2, 1, 2, 3, 0, 3]
    for case, ids in expected.items():
        capture = results[f"candidate-{case}"]
        assert capture["page_ids"] == ids, f"{case}: {capture}"
        assert capture["page_ids_with_header_qty_one"] == ids, f"{case}: {capture}"
        for line in capture["pjl"]:
            key, value = re.split(r"\s*=\s*", line, maxsplit=1)
            if key.endswith(("QTY", "COPIES")):
                assert int(value) == 1, f"{case}: {line}"
            if case == "duplex-default" and key.endswith("DUPLEX"):
                assert value == "ON", f"{case}: {line}"
    def media_commands(case):
        return [line for line in results[f"candidate-{case}"]["pjl"] if "MEDIATYPE" in line or "MEDIAPREPRINTED" in line]

    assert "@PJL SET MEDIATYPE = PAPER" in media_commands("single")
    assert "@PJL SET MEDIATYPE = LETTERHEAD" in media_commands("single-properties")
    assert media_commands("single-properties") == media_commands("uncollated-properties"), "Copy expansion changed the selected media"
elif len(results) != 4:
    raise SystemExit("Expected both copy orders from each binary")
