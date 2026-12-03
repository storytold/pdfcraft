"""Verify that the MSI-installed desktop application opens the synthetic PDF."""
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import time

installed, source, output = (Path(arg).resolve() for arg in sys.argv[1:])
with socket.socket() as reserve:
    reserve.bind(("127.0.0.1", 0))
    port = str(reserve.getsockname()[1])
token = Path(os.environ["RUNNER_TEMP"]) / f"installed-pdfcraft-rc-{secrets.token_hex(8)}.token"
token.write_text(secrets.token_hex(32), encoding="utf-8")
control = ["--control", port, "--control-token-file", token]
result = [installed / "pdfcraft-cli.exe", "ui", *control]
process = None
try:
    process = subprocess.Popen([installed / "pdfcraft.exe", *control, source])
    deadline = time.monotonic() + 60
    while True:
        if process.poll() is not None:
            raise RuntimeError(f"installed desktop exited with status {process.returncode}")
        try:
            state = json.loads(subprocess.check_output([*result, "inspect"], stderr=subprocess.DEVNULL, timeout=5))
            if source.name in json.dumps(state):
                break
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired, json.JSONDecodeError):
            pass
        if time.monotonic() >= deadline:
            raise RuntimeError("installed desktop did not open the fixture")
        time.sleep(0.5)
    (output / "installed-desktop-inspect.json").write_text(json.dumps(state, indent=2), encoding="utf-8")
    (output / "installed-desktop-launch.json").write_text(json.dumps({"pid": process.pid, "executable": str(installed / "pdfcraft.exe")}))
    subprocess.run([*result, "quit"], check=True, timeout=20)
    assert process.wait(timeout=20) == 0
    print("The MSI-installed desktop opened the synthetic PDF and exited normally")
finally:
    if process is not None and process.poll() is None:
        process.terminate()
        process.wait(timeout=10)
    token.unlink(missing_ok=True)
