"""Compare the shared library against libcups' independent decoding of the active queue."""
from pathlib import Path
import cups
import json
import subprocess
import sys

binary, queue, results = sys.argv[1:]
def run(name, key, w, h):
    line = subprocess.check_output([binary, name, key, str(w), str(h)], text=True)
    return json.loads(line)

client = cups.Connection()
rows = client.getPrinterAttributes(queue, requested_attributes=["media-col-database"]).get("media-col-database", [])
if isinstance(rows, dict):
    rows = [rows]
Path(results, "driver-media-col.json").write_text(json.dumps(rows, indent=2))
records = []
for r in rows:
    dims = r.get("media-size", {})
    w, h = dims.get("x-dimension"), dims.get("y-dimension")
    key = r.get("media-key") or r.get("media-size-name")
    if not key or not isinstance(w, int) or not isinstance(h, int):
        continue
    pts = 72 / 2540
    margins = [r.get("media-"+edge+"-margin") for edge in ["left","bottom","right","top"]]
    if not all(isinstance(n,int) for n in margins):
        continue
    if w not in range(20900,21100) or h not in range(29600,29800):
        continue
    got = run(queue, key, w*pts, h*pts)
    assert got and all(abs(a-n*pts)<0.001 for a,n in zip(got,margins)), (key,got,r)
    assert run(queue+"/photo",key,w*pts,h*pts)==got
    assert run(queue,key,612,792) is None
    records.append({"key":key,"hundredths_mm":margins,"points":got})
assert records, rows
assert any(all(edge==0 for edge in r["hundredths_mm"]) for r in records), records
assert any(len(set(r["hundredths_mm"]))==4 for r in records), records
assert run(queue,"missing-form",595,842) is None
assert not client.getJobs(), "geometry query must not submit jobs"
print(json.dumps(records,indent=2))
