"""Read every requested page from the print driver's final PCL output."""
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor
import json
import re
import subprocess
from PIL import Image

root=Path("decoded")
errors=[]
results={}
def label(path):
    with Image.open(path) as image: dims=image.size
    text=subprocess.check_output(["tesseract",str(path),"stdout","--psm","6"],text=True,stderr=subprocess.DEVNULL)
    found=re.search(r"\bRC\s+PAGE\s+(\d+)\b",text,re.I)
    return (int(found.group(1)) if found else None,dims)
for case in ("long","raster","collated","uncollated","plotter"):
    if case=="plotter" and (root/"plotter-refused.txt").exists():
        results[case]="24 x 36 in refused before spooling"
        continue
    paths=sorted(root.glob(f"{case}-*.png"),key=lambda p:int(p.stem.split("-")[-1]))
    with ThreadPoolExecutor(max_workers=2) as pool:
        sheets=list(pool.map(label,paths))
    ids=[n for n,_ in sheets]
    expected={"long":list(range(1,105)),"raster":[1],"collated":[1,2,3,4]*2,"uncollated":[1,1,2,2,3,3,4,4],"plotter":[1]}[case]
    dims=(3456,5184) if case=="plotter" else (1224,1584)
    if not sheets or any(abs(w-dims[0])>4 or abs(h-dims[1])>4 for _,(w,h) in sheets):
        errors.append(f"{case}: incorrect stock")
    pjl=(root/f"{case}-copies.txt").read_text(encoding="utf-8-sig").strip() if (root/f"{case}-copies.txt").exists() else ""
    results[case]={"page_ids":ids,"paper_pixels":sorted(set(d for _,d in sheets)),"driver_copy_commands":pjl}
    if ids!=expected:
        errors.append(f"{case}: decoded {ids}, expected {expected}; driver-side copies evidence: {pjl}")
print(json.dumps(results))
(root/"measurements.json").write_text(json.dumps({"jobs":results,"errors":errors},indent=2))
if errors: raise SystemExit("\n".join(errors))
