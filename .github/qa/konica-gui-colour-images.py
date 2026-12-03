"""Verify color and page order independently of PdfCraft and the PCL driver's UI."""
import json
from pathlib import Path
import re
import subprocess

from PIL import Image, ImageStat

root = Path("decoded")
ui = json.loads((root / "ui.json").read_text())
facts = {}
errors = []
for variant in ("released", "candidate"):
    facts[variant] = {}
    for case in ("color", "gray", "color-again"):
        observations = facts[variant][case] = []
        job = ui.get(variant, {}).get(case, {})
        paths = sorted(path for path in root.glob(f"{variant}-{case}-*.png")
                       if re.fullmatch(rf"{variant}-{case}-[0-9]+\.png", path.name))
        if len(paths) != 4 or job.get("error"):
            errors.append(f"{variant} {case}: {job.get('error', 'missing sheets')}")
        if not job.get("properties", {}).get("accepted") or job.get("grayscale_before_print") != str(case == "gray").lower():
            errors.append(f"{variant} {case}: expected accepted Properties and explicitly chosen grayscale state")
        for number, path in enumerate(paths, 1):
            with Image.open(path) as raw:
                image = raw.convert("RGB")
                width, height = image.size
                rgb = ImageStat.Stat(image.crop((185, 925, 285, 955))).mean
            text = subprocess.check_output(["tesseract", str(path), "stdout", "--psm", "6"], text=True).strip()
            label_ok = bool(re.search(rf"\bRC\s+PAGE\s+{number}\b", text, re.I))
            mark = "red" if rgb[0] - max(rgb[1:]) > 60 else "gray" if max(rgb) - min(rgb) < 12 and max(rgb) < 235 else "other"
            observations.append(dict(number=number, label=text, pixels=[width, height], mark=mark, rgb=rgb))
            if not (abs(width - 1224) <= 4 and abs(height - 1584) <= 4 and label_ok):
                errors.append(f"{path.name}: wrong media or page marker")
            if case != "gray" and mark != "red" or variant == "candidate" and case == "gray" and mark != "gray":
                errors.append(f"{path.name}: unexpected rendered swatch {rgb}")

result = dict(rendered=facts, ui=ui)
(root / "measurements.json").write_text(json.dumps(result, indent=2))
print(json.dumps(result, indent=2))
if errors:
    raise SystemExit("\n".join(errors))
