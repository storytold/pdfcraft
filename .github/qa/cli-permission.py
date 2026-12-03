import json
import secrets
import subprocess
import sys
import tempfile
from pathlib import Path

cli, mode, source, queue, evidence_dir = sys.argv[1:]
source = Path(source).resolve()
out = Path(evidence_dir).resolve()
refusal = "don't allow printing"

def step(tool, **args):
    return {"tool": tool, "args": args}

def run_script(folder, steps):
    script = folder / "request.json"
    script.write_text(json.dumps(steps), encoding="utf-8")
    return subprocess.run([cli, "run", "--script", str(script), "--report"], cwd=folder,
                          capture_output=True, text=True, timeout=100)

with tempfile.TemporaryDirectory() as name:
    folder = Path(name)
    protected = folder / "restricted.pdf"
    setup = run_script(folder, [step("doc_open", path=str(source)),
                                step("doc_protect", doc=1, permissions_password=secrets.token_hex(24), printing="none"),
                                step("doc_save", doc=1, path=str(protected))])
    if setup.returncode or not json.loads(setup.stdout)["ok"] or not protected.is_file():
        raise RuntimeError("Could not create the synthetic print-restricted document")
    steps = [step("doc_open", path=str(protected)), step("doc_print", doc=1, printer=queue, pages="2,4",
                                                         layout="actual", paper="Letter")]
    if mode == "range":
        proc = run_script(folder, steps)
        report = json.loads(proc.stdout)
        (out / "cli-refusal.json").write_text(json.dumps(report, indent=2))
        assert proc.returncode != 0 and report["ok"] is False
        opening, printing = report["steps"]
        assert opening["status"] == "ok" and printing["status"] == "error"
        assert refusal in printing["error"], printing
    else:
        calls = [{"jsonrpc":"2.0", "id":0, "method":"initialize", "params":{}}]
        for index, request in enumerate(steps, 1):
            calls.append({"jsonrpc":"2.0", "id":index, "method":"tools/call",
                          "params":{"name":request["tool"], "arguments":request["args"]}})
        proc = subprocess.run([cli, "mcp"], cwd=folder, input="".join(json.dumps(c)+"\n" for c in calls),
                              capture_output=True, text=True, timeout=100)
        replies = [json.loads(line) for line in proc.stdout.splitlines()]
        (out / "mcp-refusal.json").write_text(json.dumps(replies, indent=2))
        assert proc.returncode == 0 and [r["id"] for r in replies] == [0,1,2], replies
        assert not replies[1]["result"]["isError"]
        result = replies[2]["result"]
        assert result["isError"] and refusal in result["content"][0]["text"], result
