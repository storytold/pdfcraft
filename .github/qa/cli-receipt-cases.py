import json, os, subprocess, sys
from pathlib import Path
cli, queue, case, source = sys.argv[1:]
out = Path("evidence")
options = {"doc":1,"printer":queue,"layout":"actual","orientation":"portrait","paper":"Letter"}
if case in ("range","mcp"): options["pages"]="2,4"
steps=[{"tool":"doc_open","args":{"path":str(Path(source).resolve())}},{"tool":"doc_print","args":options}]
script=out/(case+"-request.json"); script.write_text(json.dumps(steps))
if case=="direct":
    r=subprocess.run([cli,str(script)],capture_output=True,text=True,timeout=140)
    payload=[json.loads(line) for line in r.stdout.splitlines()]
    result=payload[-1]
elif case=="mcp":
    calls=[{"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}]
    for i,step in enumerate(steps,1):
        calls.append({"jsonrpc":"2.0","id":i,"method":"tools/call","params":{"name":step["tool"],"arguments":step["args"]}})
    r=subprocess.run([cli,"mcp"],input="".join(json.dumps(c)+"\n" for c in calls),capture_output=True,text=True,timeout=140)
    payload=[json.loads(line) for line in r.stdout.splitlines()]
    response,=[v for v in payload if v.get("id")==2]
    assert not response.get("error") and not response["result"].get("isError"),response
    result=json.loads(response["result"]["content"][0]["text"])
else:
    r=subprocess.run([cli,"run","--script",str(script),"--report"],capture_output=True,text=True,timeout=140)
    payload=json.loads(r.stdout)
    assert payload["ok"],payload
    result=payload["steps"][-1]["result"][0]
(out/(case+"-report.json")).write_text(json.dumps(payload,indent=2))
assert r.returncode==0,r.stderr
assert result["sheets"]==(2 if case in ("range","mcp") else 4) and result["job"],result
if case!="direct": assert isinstance(result["queue_job_id"],int) and result["queue_job_id"]>0,result
(out/(case+"-result.json")).write_text(json.dumps(result,indent=2))
