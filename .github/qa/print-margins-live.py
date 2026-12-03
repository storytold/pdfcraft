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
driver=subprocess.check_output([sys.argv[0].replace("print-margins-live.py","print-margins-oracle"),queue],text=True)
Path(results,"driver-media-col.json").write_text(json.dumps(driver.splitlines(),indent=2))
records=[]
for line in driver.splitlines():
    key, *numbers = line.split("\t")
    w,h,*margins=map(int,numbers)
    pts = 72 / 2540
    if w not in range(20900,21100) or h not in range(29600,29800):
        continue
    got = run(queue, key, w*pts, h*pts)
    assert got and all(abs(a-n*pts)<0.001 for a,n in zip(got,margins)), (key,got,margins)
    assert run(queue+"/photo",key,w*pts,h*pts)==got
    assert run(queue,key,612,792) is None
    records.append({"key":key,"hundredths_mm":margins,"points":got})
assert records, driver
assert any(all(edge==0 for edge in r["hundredths_mm"]) for r in records), records
assert any(len(set(r["hundredths_mm"]))==4 for r in records), records
assert run(queue,"missing-form",595,842) is None
assert not client.getJobs(), "geometry query must not submit jobs"
print(json.dumps(records,indent=2))
