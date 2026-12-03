"""Compare print UI jobs from two installed-in-place portable packages."""
import json
import os
from pathlib import Path
import re
import secrets
import socket
import subprocess
import sys
import tempfile
import time

from pywinauto import Desktop
import win32con
import win32gui
import win32print


def wait(predicate, message, seconds=38):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        result = predicate()
        if result is not None and result is not False:
            return result
        time.sleep(0.25)
    raise RuntimeError(message)


def label(text):
    return re.sub(r"[&:.…]", "", text).strip().lower()


def native_properties(pid):
    return next((window for window in Desktop(backend="win32").windows(process=pid)
                 if window.is_visible() and window.descendants(class_name="SysTabControl32")), None)


def colour_combo(window):
    for control in window.descendants(class_name="ComboBox"):
        if control.is_visible() and control.is_enabled():
            items = control.item_texts()
            normalized = {label(item).replace(" ", "") for item in items}
            has_colour = bool(normalized & {"autocolor", "fullcolor", "color", "autocolour", "fullcolour", "colour"})
            has_gray = bool(normalized & {"grayscale", "greyscale", "monochrome", "blackandwhite"})
            if has_colour and has_gray:
                return control, items
    return None


def native_select(control, index):
    win32gui.SendMessage(control.handle, win32con.CB_SETCURSEL, index, 0)
    parent = win32gui.GetParent(control.handle)
    for notice in (win32con.CBN_SELCHANGE, win32con.CBN_SELENDOK):
        command = win32gui.GetDlgCtrlID(control.handle) | (notice << 16)
        win32gui.SendMessage(parent, win32con.WM_COMMAND, command, control.handle)


def capture(port, destination, check_notice):
    size_before = None
    verify_after = time.monotonic()

    def finished():
        nonlocal size_before, verify_after
        try:
            size = port.stat().st_size
            if size > 0 and size == size_before:
                blob = port.read_bytes()
                if b"@PJL EOJ" in blob[-16384:]:
                    return blob
            size_before = size
        except OSError:
            pass
        if time.monotonic() >= verify_after:
            check_notice()
            verify_after = time.monotonic() + 0.6
        return None

    blob = wait(finished, "native queue did not emit a complete PCL job", 55)
    destination.write_bytes(blob)
    port.unlink()
    before_pcl = blob.split(b"ENTER LANGUAGE", 1)[0]
    return {match[0].decode("ascii"): match[1].decode("ascii").strip()
            for match in re.findall(rb"@PJL SET (HOLD|BOXHOLDTYPE|RESOLUTION|COLORMODE|RENDERMODE|BITSPERPIXEL|MLT2COLOR)\s*=\s*([^\r\n]+)", before_pcl)}


class Application:
    def __init__(self, desktop, cli, source, queue):
        self.cli = cli
        self.source = source
        self.queue = queue
        with socket.socket() as reserve:
            reserve.bind(("127.0.0.1", 0))
            port = reserve.getsockname()[1]
        self.token = Path(tempfile.gettempdir()) / f"pdfcraft-colour-{secrets.token_hex(10)}.token"
        self.control = ["--control", str(port), "--control-token-file", self.token]
        self.process = subprocess.Popen([desktop, *self.control, source], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def command(self, method, **params):
        return [self.cli, "ui", *self.control, method, *[f"{key}={value}" for key, value in params.items()]]

    def request(self, method, **params):
        try:
            result = subprocess.run(self.command(method, **params), capture_output=True, timeout=7)
            return json.loads(result.stdout) if result.returncode == 0 else None
        except (ValueError, subprocess.TimeoutExpired):
            return None

    def widgets(self):
        return (self.request("inspect") or {}).get("widgets", [])

    def target(self, labels, toggle=None):
        return next((widget for widget in self.widgets()
                     if widget.get("enabled") and widget.get("clickable")
                     and label(widget.get("label", "")) in labels
                     and (toggle is None or widget.get("toggled") == toggle)), None)

    def tap(self, widget):
        return subprocess.Popen(self.command("click", id=widget["id"]),
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def open(self):
        wait(lambda: self.source.name in json.dumps(self.widgets()), "packaged desktop did not open fixture")
        if not self.target({"properties", "print settings"}):
            wait(lambda: self.request("command", id="print.dialog"), "desktop did not open Print")
        wait(lambda: any(self.queue in str(w.get("value", "")) or self.queue in w.get("label", "")
                         for w in self.widgets()), "desktop Print did not select the private PCL queue")

    def grayscale(self, chosen, facts):
        labels = {"print in grayscale", "grayscale"}
        expected = "true" if chosen else "false"
        control = wait(lambda: self.target(labels), "desktop did not expose a Grayscale toggle")
        facts["grayscale_before"] = control.get("toggled")
        if control.get("toggled") != expected:
            with self.tap(control):
                wait(lambda: self.target(labels, expected), "desktop did not apply app Grayscale choice")
        facts["grayscale_before_print"] = wait(lambda: self.target(labels, expected), "app lost Grayscale state")["toggled"]

    def properties(self, facts, choose=None, cancel=False):
        control = wait(lambda: self.target({"properties", "print settings"}), "desktop did not expose native Properties")
        with self.tap(control) as request:
            try:
                modal = wait(lambda: native_properties(self.process.pid), "native Properties did not open")
                facts["opened"] = True
                available = colour_combo(modal)
                if available:
                    combo, items = available
                    facts["colour_items"] = items
                    facts["initial_colour"] = combo.selected_text()
                    if choose == "different-colour":
                        options = [item for item in items if label(item).replace(" ", "") in {"fullcolor", "autocolor", "color", "fullcolour", "autocolour", "colour", "2color", "2colour"}]
                        selection = next((item for item in options if item != facts["initial_colour"]), None)
                        if selection:
                            native_select(combo, items.index(selection))
                    elif choose == "gray":
                        index = next(i for i, item in enumerate(items) if label(item).replace(" ", "") in {"grayscale", "greyscale", "monochrome", "blackandwhite"})
                        native_select(combo, index)
                    facts["submitted_colour"] = combo.selected_text()
                # The actual property sheet dispatches IDOK and runs PSN_APPLY.
                # Its HWND belongs to the packaged app, and Properties was opened from its current draft.
                button_id = win32con.IDCANCEL if cancel else win32con.IDOK
                button = win32gui.GetDlgItem(modal.handle, button_id)
                if not button or not win32gui.IsWindowEnabled(button):
                    raise RuntimeError("native Properties did not expose the requested action")
                win32gui.PostMessage(modal.handle, win32con.WM_COMMAND, button_id, button)
                wait(lambda: native_properties(self.process.pid) is None, "native Properties did not close")
                facts["cancelled" if cancel else "accepted"] = True
            finally:
                if request.poll() is None:
                    request.kill()

    def print(self, port, destination, facts):
        control = wait(lambda: self.target({"print"}), "desktop did not expose the enabled Print action")
        previous = (self.request("state") or {}).get("notice")

        def watch_notice():
            notice = (self.request("state") or {}).get("notice")
            if notice and notice != previous:
                facts["print_notice"] = notice
                if "nothing was sent" in notice.lower():
                    raise RuntimeError(notice)

        with self.tap(control) as request:
            try:
                facts["pjl"] = capture(port, destination, watch_notice)
                if "print_notice" not in facts:
                    watch_notice()
            finally:
                facts["print_control_exit_before_cleanup"] = request.poll()
                if request.poll() is None:
                    request.kill()

    def close(self):
        if self.process.poll() is None:
            self.request("quit")
            try:
                self.process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=10)
        self.token.unlink(missing_ok=True)

    def failure_evidence(self, destination):
        state = self.request("state")
        widgets = self.widgets()
        (destination.with_suffix(".json")).write_text(json.dumps({"state": state, "widgets": widgets}, indent=2), encoding="utf-8")
        subprocess.run([*self.command("screenshot"), "--out", destination.with_suffix(".png")],
                       capture_output=True, timeout=12)


source, queue, port, output, release, release_cli, rc, rc_cli = sys.argv[1:]
source, port, output = map(Path, (source, port, output))
try:
    original_default = win32print.GetDefaultPrinter()
except RuntimeError:
    original_default = None
win32print.SetDefaultPrinter(queue)
facts = {}


def persist():
    (output / "ui.json").write_text(json.dumps(facts, indent=2), encoding="utf-8")


try:
    for key, desktop, cli in (("released", release, release_cli), ("candidate", rc, rc_cli)):
        cases = facts[key] = {}
        os.environ["APPDATA"] = str(output.parent / (key + "-settings"))
        app = Application(desktop, cli, source, queue)
        try:
            for case, gray in (("color", False), ("gray", True), ("color-again", False)):
                outcome = cases[case] = {}
                try:
                    app.open()
                    if case == "gray":
                        app.grayscale(True, outcome)
                        app.properties(outcome.setdefault("gray_properties_seed", {}), cancel=True)
                        app.grayscale(False, outcome.setdefault("color_before_properties", {}))
                    app.properties(outcome.setdefault("properties", {}))
                    if case == "color":
                        app.properties(outcome.setdefault("reopen", {}), cancel=True)
                    app.grayscale(gray, outcome)
                    app.print(port, output / f"{key}-{case}.prn", outcome)
                except Exception as error:
                    outcome["error"] = str(error)
                finally:
                    persist()
            # Observe whether a Properties-only gray selection updates the app checkbox.
            if len(cases) == 3 and "error" not in cases["color-again"]:
                extra = cases["driver-gray-observed"] = {}
                try:
                    app.open()
                    app.properties(extra.setdefault("properties", {}), choose="gray")
                    toggle = app.target({"print in grayscale", "grayscale"})
                    extra["app_grayscale_after_properties"] = toggle.get("toggled") if toggle else None
                except Exception as error:
                    extra["error"] = str(error)
                finally:
                    persist()
        finally:
            app.close()
finally:
    if original_default:
        win32print.SetDefaultPrinter(original_default)

print(json.dumps(facts, indent=2))
