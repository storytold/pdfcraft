"""Validate installed PPD form identity, point values, saved instance, and queue state."""
import json
from pathlib import Path
import re
import subprocess
import sys

import cups

candidate, queue, installed = sys.argv[1:]
driver = Path(installed).read_text(encoding="latin-1")
records = {}

def query(destination, form, w, h):
    return json.loads(subprocess.check_output([candidate, destination, form, str(w), str(h)]))

for key, expected in (("A4", [5,8,17,20]), ("A4.Fullbleed", [0,0,0,0])):
    def field(name):
        values = re.findall(r"^\*"+name+r" "+re.escape(key)+r'(?:/[^:]*)?:\s*"([^"]+)"', driver, re.MULTILINE)
        assert len(values)==1, (name,key,values)
        return list(map(float, values[0].split()))
    width, height = field("PaperDimension")
    left,bottom,right,top = field("ImageableArea")
    edges = [left,bottom,width-right,height-top]
    assert edges == expected, (key,edges,expected)
    for selected in (queue, queue+"/photo"):
        assert query(selected,key,width,height) == edges, (selected,key,edges)
        assert query(selected,key,612,792) is None
    records[key] = edges
assert query(queue,"missing-form",595,842) is None
assert not cups.Connection().getJobs(), "geometry query must not submit jobs"
print(json.dumps(records,indent=2))
