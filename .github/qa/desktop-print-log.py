"""Exercise the desktop Print command against two controlled failures on a disposable runner."""
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time

results = Path("print-log-results").resolve()
results.mkdir(exist_ok=True)
root = Path(tempfile.mkdtemp(prefix="pdfcraft-diagnostics-"))
binary = root / "pdfcraft"
shutil.copy2(sys.argv[1], binary)
(root / "portable.txt").touch()
fixture = Path("crates/ui-egui/tests/data/form.pdf").resolve()
assert fixture.is_file()
queue = "CraftLogCapture"
token = secrets.token_hex(32)
with socket.socket() as reserved:
    reserved.bind(("127.0.0.1", 0))
    port = reserved.getsockname()[1]

env = dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(root), XDG_DATA_HOME=str(root),
           XDG_RUNTIME_DIR=str(root), PDFCRAFT_CONTROL_TOKEN=token, LC_ALL="C", PDFCRAFT_RENDERER="gl",
           LIBGL_ALWAYS_SOFTWARE="1", RUST_LOG="info")
env.pop("WAYLAND_DISPLAY", None)
env.pop("PDFCRAFT_CONFIG_DIR", None)
process = subprocess.Popen([binary, "--new-window", "--control", str(port), fixture], env=env)
logfile = root / "PdfCraftData/logs/pdfcraft.log"
def logs():
    return logfile.read_text(errors="replace") if logfile.is_file() else ""
def until(label, probe, seconds=45):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"desktop exited during {label}: {process.returncode}")
        value = probe()
        if value:
            return value
        time.sleep(0.1)
    raise RuntimeError(f"timed out waiting for {label}")

def connect():
    try:
        conn = socket.create_connection(("127.0.0.1",port), 1)
        conn.settimeout(15)
        return conn
    except OSError:
        return None

events = {}
try:
    until("first desktop frame", lambda: "first UI pass finished" in logs(), 90)
    with until("control connection", connect) as conn, conn.makefile("rwb") as stream:
        request_id = 0
        def call(method, params=None):
            global request_id
            request_id += 1
            stream.write((json.dumps(dict(id=request_id,method=method,params=params or {}))+"\n").encode())
            stream.flush()
            resp=json.loads(stream.readline())
            if not resp.get("ok"):
                raise RuntimeError(f"{method}: {resp.get('error')}")
            return resp.get("result")
        def print_dialog():
            call("ui.command", {"id":"print.dialog"})
            until("Print dialog", lambda: call("ui.state").get("dialog"))
        def set_field(field,value):
            call("ui.dialog.set",{"dialog":"top","field":field,"value":value})
        def confirm():
            call("ui.dialog.confirm",{"dialog":"top"})
        def warnings(prefix):
            return [line.split(prefix,1)[1] for line in logs().splitlines() if prefix in line]
        call("auth", {"token":token})
        until("open fixture",lambda: call("ui.state").get("active"))
        print_dialog()
        # The real default queue was configured outside the app. Wait for discovery.
        def select_discovered_queue():
            try:
                set_field("printer", queue)
                return True
            except RuntimeError as err:
                if "printer" not in str(err).lower(): raise
                return False
        until("selected CUPS queue", select_discovered_queue)
        set_field("paper","A4")
        subprocess.run(["sudo","cupsreject","-r","QA spooler refusal",queue],check=True)
        confirm()
        def visible_spool_error():
            notice = call("ui.state").get("notice") or ""
            return next((error for error in warnings("shown to the user: ") if error and error in notice),None)
        spool_message = until("same error visible in the desktop notice and portable log",visible_spool_error)
        shared = warnings("Print job failed: ")
        assert len(shared)==1 and shared[0] in spool_message, (shared,spool_message)
        assert any(word in spool_message.lower() for word in ["accept", "reject", "refus", "spool"]),spool_message
        jobs = subprocess.check_output(["lpstat","-W","all","-o",queue],text=True).strip()
        assert not jobs,jobs
        events["cups"]={"notice":spool_message,"spool_warning":shared[0],"job_count":0}
        until("Print dialog closed",lambda: not call("ui.state").get("dialog"))
        print_dialog()
        set_field("printer",None)
        assert call("ui.state").get("dialog")
        blocker=root/"file-in-place-of-directory"
        blocker.write_text("fixture file")
        call("ui.pick",{"save":str(blocker/"proof.pdf")})
        confirm()
        def held():
            reasons=warnings("Print dialog refused the request: ")
            if not reasons: return None
            reason=reasons[-1]
            state=call("ui.state")
            return reason if state.get("dialog") and reason in (state.get("notice") or "") else None
        save_error=until("Save as PDF refusal visible and logged",held)
        assert len(warnings("Print dialog refused the request: "))==1
        assert blocker.read_text()=="fixture file"
        events["save"]={"reason":save_error,"dialog_remained_open":True}
        output=root/"saved.pdf"
        call("ui.pick",{"save":str(output)})
        confirm()
        until("successful Save as PDF retry",lambda: output.is_file() and not call("ui.state").get("dialog"))
        subprocess.run(["qpdf","--check",str(output)],check=True)
        shutil.copy2(output,results/"retry.pdf")
        before=(warnings("Print job failed: "),warnings("Print dialog refused the request: "))
        print_dialog()
        call("ui.dialog.cancel",{"dialog":"top"})
        until("cancelled dialog",lambda: not call("ui.state").get("dialog"))
        assert before==(warnings("Print job failed: "),warnings("Print dialog refused the request: "))
        assert call("ui.quit").get("quitting")
        assert process.wait(timeout=20)==0
        events["retry"]="valid PDF"
        events["cancel"]="no additional print warning"
finally:
    if process.poll() is None:
        process.terminate()
        try:process.wait(timeout=8)
        except subprocess.TimeoutExpired:
            process.kill();process.wait()
    diagnostic=[line for line in logs().splitlines() if any(p in line for p in ["shown to the user:", "Print job failed:", "Print dialog refused the request:"])]
    assert token not in str(diagnostic)
    (results/"print-warnings.txt").write_text("\n".join(diagnostic)+"\n")
    (results/"observations.json").write_text(json.dumps(events,indent=2))
    print(json.dumps(events,indent=2))
