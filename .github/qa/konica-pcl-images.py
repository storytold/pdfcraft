"""Inspect the numbered pages and their solid red/gray marker after GhostPCL rendering."""
from pathlib import Path
import json
import re
import subprocess
from PIL import Image, ImageStat

root = Path("decoded")
results = []
errors = []
for case, ids in (("color", [1,2,3,4]), ("gray", [1,2,3,4]), ("range", [2,4])):
    paths = sorted(root.glob(f"{case}-*.png"))
    if len(paths) != len(ids):
        errors.append(f"{case}: expected {len(ids)} sheets, found {len(paths)}")
    for path, number in zip(paths, ids):
        with Image.open(path) as raw:
            image = raw.convert("RGB")
            width, height = image.size
            patch = ImageStat.Stat(image.crop((185,925,285,955))).mean
        words = subprocess.check_output(["tesseract", str(path), "stdout", "--psm", "6"], text=True).strip()
        good_mark = (max(patch)-min(patch) < 12 and max(patch)<235) if case=="gray" else (patch[0]-max(patch[1:])>60)
        matched = bool(re.search(rf"\bRC\s+PAGE\s+{number}\b", words, re.I))
        results.append(dict(file=path.name, expected_page=number, label=words, pixels=[width,height], mark_rgb=patch))
        if not (abs(width-1224)<=4 and abs(height-1584)<=4 and matched and good_mark):
            errors.append(f"{path.name}: size {image.size}, label {words!r}, colour {patch}")
data = json.dumps(results,indent=2)
(root/"measurements.json").write_text(data)
print(data)
if errors:
    raise SystemExit("\n".join(errors))
