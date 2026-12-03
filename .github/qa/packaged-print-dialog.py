"""Smoke test an already-built portable desktop using its loopback control interface."""
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time

out = Path("verified")
out.mkdir()
desktop, = Path("unpack").rglob("pdfcraft.exe")
cli = desktop.with_name("pdfcraft-cli.exe").resolve()
source, = Path("smoke").rglob("four-pages.pdf")
with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    port = str(sock.getsockname()[1])

with tempfile.TemporaryDirectory() as temp:
    # Let the server create the token with the same restricted Windows ACL it validates.
    control = ["--control", port, "--control-token-file", str(Path(temp) / "control.token")]
    def call(*args):
        result = subprocess.run([cli, "ui", *control, *args], capture_output=True, timeout=12)
        if result.returncode:
            raise RuntimeError(result.stderr.decode(errors="replace").strip())
        return json.loads(result.stdout)
    def until(check):
        deadline = time.monotonic() + 80
        last = ""
        while time.monotonic() < deadline:
            if app.poll() is not None:
                raise RuntimeError(f"Desktop exited with status {app.returncode}, last response {last}")
            try:
                value = check()
                if value:
                    return value
            except (RuntimeError, subprocess.TimeoutExpired) as exc:
                last = str(exc)
            time.sleep(0.5)
        raise TimeoutError(f"Timed out waiting for desktop: {last}")

    def dialog():
        data = call("inspect", "limit=1500")
        text = json.dumps(data).lower()
        return data if "print" in text and ("grayscale" in text or "copies" in text) else None

    with (out / "desktop.log").open("wb") as log:
        app = subprocess.Popen([desktop.resolve(), *control, source.resolve()],
                               stdout=log, stderr=subprocess.STDOUT,
                               env=dict(os.environ, RUST_BACKTRACE="1"))
        try:
            def opened():
                data = call("state")
                return data if source.name in json.dumps(data) else None
            initial = until(opened)
            (out / "document.json").write_text(json.dumps(initial, indent=2))
            call("command", "id=print.dialog")
            (out / "dialog.json").write_text(json.dumps(until(dialog), indent=2))
            shot = out / "print-dialog.png"
            call("screenshot", "--out", str(shot.resolve()))
            assert shot.read_bytes().startswith(b"\x89PNG\r\n\x1a\n")
            call("quit")
            assert app.wait(timeout=20) == 0
        finally:
            if app.poll() is None:
                app.terminate()
                app.wait(timeout=10)
            (out / "desktop-exit.txt").write_text(str(app.returncode))
