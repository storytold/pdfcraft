"""Render the signed driver's captured PostScript with independent CMYK separations."""
import hashlib
import json
from pathlib import Path
import subprocess

from PIL import Image, ImageStat

ROOT = Path("captured-postscript/imagesetter")
COLORS = ("Cyan", "Magenta", "Yellow", "Black")
SWATCHES = {
    "cyan": (125, (255, 0, 0, 0)),
    "magenta": (243, (0, 255, 0, 0)),
    "k_only": (361, (0, 0, 0, 255)),
    "rich_black": (479, (153, 102, 102, 255)),
}


def postscript(case):
    raw = (ROOT / f"{case}.prn").read_bytes()
    start, stop = raw.find(b"%!PS-Adobe-"), raw.rfind(b"%%EOF")
    assert 0 <= start < stop, case
    source = ROOT / f"{case}.ps"
    source.write_bytes(raw[start:stop + len(b"%%EOF")] + b"\n")
    return source, hashlib.sha256(raw).hexdigest()


def measure(source, name):
    plates = ROOT / "plates"
    plates.mkdir(exist_ok=True)
    pattern = plates / f"{name}-%d.tif"
    subprocess.run(
        [
            "gs", "-q", "-dSAFER", "-dNOPAUSE", "-dBATCH", "-r72",
            "-sPAPERSIZE=letter", "-dFIXEDMEDIA", "-sDEVICE=tiffsep",
            "-dOverrideICC", f"-sOutputFile={pattern}", str(source),
        ],
        check=True, timeout=60,
    )
    planes = list(plates.glob(f"{name}-*(*).tif"))
    assert len(planes) == 4, (name, planes)
    result = {patch: [] for patch in SWATCHES}
    for color in COLORS:
        matches = list(plates.glob(f"{name}-*({color}).tif"))
        assert len(matches) == 1, (name, color, matches)
        with Image.open(matches[0]) as image:
            assert image.size == (612, 792), (name, color, image.size)
            plane = image.convert("L")
            for patch, (x, _) in SWATCHES.items():
                pixel = ImageStat.Stat(plane.crop((x - 6, 390, x + 6, 402))).median[0]
                result[patch].append(255 - int(pixel))
    return result


def compare(samples):
    for patch, (_, expected) in SWATCHES.items():
        seen = samples[patch]
        assert all(abs(actual - target) <= 2 for actual, target in zip(seen, expected)), (patch, seen, expected)


def main():
    report = {"fixture": measure(ROOT / "chart.pdf", "fixture")}
    compare(report["fixture"])
    for case in ("passthrough", "fallback"):
        source, digest = postscript(case)
        report[case] = {"sha256": digest, "swatches": measure(source, case)}
    output = json.dumps(report, indent=2) + "\n"
    (ROOT / "plates.json").write_text(output, encoding="utf-8")
    print(output)
    compare(report["passthrough"]["swatches"])


if __name__ == "__main__":
    main()
