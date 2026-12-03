"""Read the actual label and invoice text from every driver output sheet."""
from pathlib import Path
import json
import re
import subprocess
from PIL import Image

root=Path("decoded")
results=[]
errors=[]
for version in ("release","candidate"):
    for kind in ("text","image"):
        files=sorted(root.glob(f"{version}-{kind}-*.png"))
        if len(files)!=3:
            errors.append(f"{version}/{kind}: {len(files)} pages")
        for idx,file in enumerate(files,1):
            with Image.open(file) as im: size=im.size
            text=subprocess.check_output(["tesseract",str(file),"stdout","--psm","6"],text=True)
            correct=all(re.search(pattern,text,re.I) for pattern in (rf"\bRC PAGE {idx}\b",rf"Invoice item {idx} of 3","Office print comparison"))
            row=dict(version=version,kind=kind,sheet=idx,words=text.strip(),pixels=size,passed=bool(correct) and size==(1224,1584))
            results.append(row)
            if not row["passed"]: errors.append(f"{version}/{kind}/{idx}: {row}")
print(json.dumps(results,indent=2))
(root/"measurements.json").write_text(json.dumps({"pages":results,"errors":errors},indent=2))
if errors: raise SystemExit("\n".join(errors))
