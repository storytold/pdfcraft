"""Use the packaged CLI to retain the print layout and submit one job to a private Windows queue."""
import json
from pathlib import Path
import re
import subprocess
import sys

cli, folder, cases_dir = (Path(arg).resolve() for arg in sys.argv[1:4])
queue, case = sys.argv[4:6]
assert re.fullmatch(r"PdfCraft RC v3 [0-9a-f]{32}", queue)
selection = {"color": None, "gray": None, "color-range": "2,4"}[case]
count = 2 if selection else 4
settings = {"doc": 1, "layout": "actual", "paper": "Letter", "orientation": "portrait", "grayscale": case == "gray"}
if selection:
    settings["pages"] = selection

def run(suffix, **destination):
    steps = [
        {"tool": "doc_open", "args": {"path": str(cases_dir / "source.pdf")}},
        {"tool": "doc_print", "args": settings | destination},
    ]
    script = folder / f"{case}-{suffix}-request.json"
    script.write_text(json.dumps(steps, indent=2), encoding="utf-8")
    call = subprocess.run([cli, "run", "--script", script, "--report"], capture_output=True, timeout=120)
    (folder / f"{case}-{suffix}-receipt.json").write_bytes(call.stdout)
    (folder / f"{case}-{suffix}-stderr.log").write_bytes(call.stderr)
    if call.returncode:
        raise RuntimeError(f"{suffix} failed with CLI exit status {call.returncode}: {call.stderr.decode(errors='replace')}")
    report = json.loads(call.stdout)
    assert report["ok"], report
    _, completed = report["steps"]
    assert completed["tool"] == "doc_print" and completed["status"] == "ok", completed
    result, = completed["result"]
    assert (result["pages"], result["sheets"]) == (count, count), result
    if suffix == "native":
        assert result["job"] == f"spooled {count} sheet(s)", result
    print(f"{case}/{suffix}: {result}", flush=True)

run("layout", path=str(folder / f"{case}-layout.pdf"))
run("native", printer=queue)
