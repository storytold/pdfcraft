"""Exercise native Secure Print with isolated file-port jobs and publish only allowed facts."""
import ctypes as ct
from ctypes import wintypes as wt
import json
from pathlib import Path
import re
import secrets
import socket
import subprocess as sp
import sys
import time

from pywinauto import Desktop, keyboard
import win32con
import win32gui
import win32print


class CheckFailure(Exception):
    """A failure with a fixed, safe-to-publish test description."""


def require(condition, message):
    if not condition:
        raise CheckFailure(message)


def wait_for(test, message, seconds=38):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = test()
        if value:
            return value
        time.sleep(0.25)
    raise CheckFailure(message)


def native(name, dll, returns, *args):
    function = getattr(dll, name)
    function.restype = returns
    function.argtypes = args
    return function


def gdi_control(queue):
    """Independent Win32 control. Submit directly using the driver-returned DEVMODE."""
    class DocInfo(ct.Structure):
        _fields_ = [("size", ct.c_int), ("name", wt.LPCWSTR), ("output", wt.LPCWSTR),
                    ("datatype", wt.LPCWSTR), ("type", wt.DWORD)]

    spool = ct.WinDLL("winspool.drv")
    gdi = ct.WinDLL("gdi32.dll")
    opaque = ct.c_void_p
    document_properties = native("DocumentPropertiesW", spool, wt.LONG, wt.HWND, wt.HANDLE,
                                  wt.LPWSTR, opaque, opaque, wt.DWORD)
    open_printer = native("OpenPrinterW", spool, wt.BOOL, wt.LPWSTR, ct.POINTER(wt.HANDLE), opaque)
    close_printer = native("ClosePrinter", spool, wt.BOOL, wt.HANDLE)
    create_dc = native("CreateDCW", gdi, wt.HDC, wt.LPCWSTR, wt.LPCWSTR, wt.LPCWSTR, opaque)
    delete_dc = native("DeleteDC", gdi, wt.BOOL, wt.HDC)
    start_doc = native("StartDocW", gdi, ct.c_int, wt.HDC, ct.POINTER(DocInfo))
    start_page = native("StartPage", gdi, ct.c_int, wt.HDC)
    draw = native("TextOutW", gdi, wt.BOOL, wt.HDC, ct.c_int, ct.c_int, wt.LPCWSTR, ct.c_int)
    end_page = native("EndPage", gdi, ct.c_int, wt.HDC)
    end_doc = native("EndDoc", gdi, ct.c_int, wt.HDC)
    abort_doc = native("AbortDoc", gdi, ct.c_int, wt.HDC)
    handle = wt.HANDLE()
    require(open_printer(queue, ct.byref(handle), None), "GDI control could not open the private queue")
    try:
        size = document_properties(None, handle, queue, None, None, 0)
        require(size > 0, "GDI control could not size DEVMODE")
        settings = ct.create_string_buffer(size)
        require(document_properties(None, handle, queue, settings, None, 2) == 1, "GDI control could not read defaults")
        # DM_IN_BUFFER | DM_OUT_BUFFER | DM_IN_PROMPT. IDOK is exactly 1.
        require(document_properties(None, handle, queue, settings, settings, 14) == 1, "GDI Properties were not accepted")
        dc = create_dc("WINSPOOL", queue, None, settings)
        require(dc, "GDI control could not apply the accepted DEVMODE")
        try:
            doc = DocInfo(ct.sizeof(DocInfo), "Secure Print control fixture", None, None, 0)
            receipt = start_doc(dc, ct.byref(doc))
            require(receipt > 0, "GDI control received no queue job ID")
            complete = False
            try:
                for page in range(1, 5):
                    require(start_page(dc) > 0, "GDI control could not start a page")
                    mark = f"Synthetic Secure Print control page {page}"
                    require(draw(dc, 420, 420, mark, len(mark)), "GDI control could not draw a page")
                    require(end_page(dc) > 0, "GDI control could not finish a page")
                require(end_doc(dc) > 0, "GDI control could not finish its job")
                complete = True
            finally:
                if not complete:
                    abort_doc(dc)
            print(f"receipt={receipt}")
        finally:
            delete_dc(dc)
    finally:
        close_printer(handle)


def visible(wrapper):
    try:
        return wrapper.is_visible() and wrapper.is_enabled()
    except Exception:
        return False


def clean_label(name):
    return re.sub(r"[&:.…]", "", name).strip().lower()


def owned_windows(pid):
    return [window for window in Desktop(backend="win32").windows(process=pid) if window.is_visible()]


def editable_fields(window):
    return [edit for edit in window.descendants(class_name="Edit")
            if visible(edit) and not (edit.style() & win32con.ES_READONLY)]


def matching_button(window, names):
    return next((control for control in window.descendants(class_name="Button")
                 if visible(control) and clean_label(control.window_text()) in names), None)


def count_controls(window):
    types = ("Button", "ComboBox", "Edit", "SysTabControl32")
    return {name: sum(visible(control) for control in window.descendants(class_name=name)) for name in types}


def set_secure(pid, case):
    def properties_dialog():
        return next((window for window in owned_windows(pid)
                     if window.descendants(class_name="SysTabControl32")), None)

    modal = wait_for(properties_dialog, "no native Properties tabbed dialog appeared")
    case["driver_properties_opened"] = True
    case["initial_controls"] = count_controls(modal)
    tabs = modal.descendants(class_name="SysTabControl32")
    basic = next(((tab, index) for tab in tabs for index, name in enumerate(tab.texts())
                  if clean_label(name) == "basic"), None)
    case["basic_tab_available"] = basic is not None
    if basic:
        tab, _ = basic
        tab.select("Basic")

    def secure_combo():
        for control in modal.descendants(class_name="ComboBox"):
            if not visible(control):
                continue
            for label in control.item_texts():
                if clean_label(label) == "secure print":
                    return control, label
        return None

    case["basic_controls"] = count_controls(modal)
    control, label = wait_for(secure_combo, "the driver does not expose an enabled Secure Print output method", 12)
    index = control.item_texts().index(label)
    # A genuine drop-down selection delivers both CBN_SELCHANGE and CBN_SELENDOK.
    # Setting the combo index alone can leave a driver's stored output mode unchanged.
    modal.set_focus()
    size = control.rectangle()
    control.click_input(coords=(size.width() - 8, size.height() // 2))
    wait_for(lambda: win32gui.SendMessage(control.handle, win32con.CB_GETDROPPEDSTATE, 0, 0),
             "the native Output Method list did not drop down", 5)
    keyboard.send_keys("{HOME}" + "{DOWN}" * index + "{ENTER}", pause=0.07)
    case["secure_method_selected"] = clean_label(control.selected_text()) == "secure print"
    require(case["secure_method_selected"], "the output-method control did not retain Secure Print")

    def credentials_dialog():
        windows = [window for window in owned_windows(pid) if window.handle != modal.handle]
        windows.extend(window for window in modal.descendants(class_name="#32770") if visible(window))
        return next((window for window in windows if 2 <= len(editable_fields(window)) <= 3
                     and matching_button(window, {"ok"})), None)

    if not credentials_dialog():
        settings = wait_for(lambda: matching_button(modal, {"user settings", "user setting"}) or credentials_dialog(),
                            "the driver did not expose a credential dialog or User Settings button", 8)
        if settings.class_name() == "Button":
            case["user_settings_button_available"] = True
            # Keyboard activation also works for the overlapping driver property-sheet pages.
            settings.set_focus()
            keyboard.send_keys("{SPACE}")
    try:
        prompt = wait_for(credentials_dialog, "the driver did not expose a recognized credential dialog", 8)
    finally:
        windows = owned_windows(pid)
        case["native_window_control_counts"] = [count_controls(window) for window in windows]
        case["driver_owned_foreground_window"] = any(window.handle == win32gui.GetForegroundWindow() for window in windows)
        case["visible_secure_dialog_caption"] = any(clean_label(window.window_text()) in {"secure print", "user settings"} for window in windows)
        case["modal_enabled_after_user_settings"] = modal.is_enabled()
    edits = sorted(editable_fields(prompt), key=lambda edit: edit.rectangle().top)
    case["credential_field_count"] = len(edits)
    credential_id = "Q" + secrets.token_hex(3).upper()
    credential_password = "Qa" + str(secrets.randbelow(900000) + 100000)
    # Never read, print, serialize or capture these controls or their values.
    edits[0].set_edit_text(credential_id)
    for edit in edits[1:]:
        edit.set_edit_text(credential_password)
    matching_button(prompt, {"ok"}).click_input()
    wait_for(lambda: not credentials_dialog(), "driver rejected the synthetic credential", 8)
    case["synthetic_credentials_accepted"] = True
    ok = wait_for(lambda: matching_button(modal, {"ok"}), "Properties has no enabled OK button", 8)
    ok.click_input()
    wait_for(lambda: not properties_dialog(), "Properties remained open after acceptance", 8)
    case["driver_properties_accepted"] = True


def read_capture(port):
    data = None
    last_size = None

    def finished():
        nonlocal data, last_size
        try:
            size = port.stat().st_size
            if size > 0 and size == last_size:
                data = port.read_bytes()
                return b"@PJL EOJ" in data[-16384:]
            last_size = size
        except OSError:
            pass
        return False

    wait_for(finished, "no completed PCL job arrived at the private file port", 55)
    port.unlink()
    head = data.split(b"ENTER LANGUAGE", 1)[0][:32768]
    options = dict(re.findall(rb"@PJL SET ([A-Z0-9_]+)\s*=\s*([^\r\n]+)", head))
    # Strictly allowlist output. An unknown value might contain credentials or driver-private data.
    hold = options.get(b"HOLD", b"").strip()
    box = options.get(b"BOXHOLDTYPE", b"").strip()
    return {
        "pcl_xl": b"PCLXL" in data[:32768],
        "hold": hold.decode("ascii") if hold in (b"ON", b"OFF", b"STORE", b"PROOF") else "other-or-absent",
        "box_hold_type": box.decode("ascii") if box in (b"PRIVATE", b"PUBLIC", b"SECURE") else "other-or-absent",
        "protected_command_present": any(key in options for key in (b"HOLDKEY", b"HOLDPIN", b"HOLDPASSWORD", b"BOXID", b"BOXPASSWORD")),
        "data_received": True,
    }


def run_visible(args, action, case):
    with sp.Popen(args, stdout=sp.PIPE, stderr=sp.DEVNULL, text=True) as process:
        try:
            action(process.pid, case)
            output, _ = process.communicate(timeout=45)
            require(process.returncode == 0, "the control process did not complete successfully")
            return output.strip()
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=10)


def app_job(binary, cli, source, queue, case, secure):
    with socket.socket() as reserve:
        reserve.bind(("127.0.0.1", 0))
        port = str(reserve.getsockname()[1])
    from tempfile import gettempdir
    token = Path(gettempdir()) / f"pdfcraft-secure-{secrets.token_hex(12)}.token"
    args = ["--control", port, "--control-token-file", token]

    def call(method, **params):
        output = sp.run([cli, "ui", *args, method, *[f"{key}={value}" for key, value in params.items()]],
                        capture_output=True, timeout=8)
        return json.loads(output.stdout) if output.returncode == 0 else None

    def widgets():
        try:
            return (call("inspect") or {}).get("widgets", [])
        except (ValueError, sp.TimeoutExpired):
            return []

    def clickable(names):
        return next((widget for widget in widgets() if widget.get("enabled") and widget.get("clickable") and
                     clean_label(widget.get("label", "")) in names), None)

    with sp.Popen([binary, *args, source], stdout=sp.DEVNULL, stderr=sp.DEVNULL) as process:
        try:
            wait_for(lambda: Path(source).name in json.dumps(widgets()),
                     "the packaged desktop could not open the fixture using authenticated UI control")
            require(call("command", id="print.dialog") is not None, "the packaged desktop rejected the Print command")
            props = wait_for(lambda: clickable({"properties", "print settings"}), "the packaged Print dialog has no Properties control")
            case["print_opened"] = True
            available = widgets()
            case["private_queue_reported"] = any(queue in str(widget.get("label", "")) or queue in str(widget.get("value", ""))
                                                       for widget in available)
            require(case["private_queue_reported"], "the app did not report the isolated default queue in Print")
            if secure:
                # The click reply can wait until the modal returns. Drive the modal independently.
                with sp.Popen([cli, "ui", *args, "click", f"id={props['id']}"], stdout=sp.DEVNULL, stderr=sp.DEVNULL) as click:
                    try:
                        set_secure(process.pid, case)
                    finally:
                        if click.poll() is None:
                            click.kill()
                            click.wait(timeout=10)
            button = wait_for(lambda: clickable({"print"}), "the packaged Print dialog has no enabled Print button")
            with sp.Popen([cli, "ui", *args, "click", f"id={button['id']}"], stdout=sp.DEVNULL, stderr=sp.DEVNULL) as click:
                case["print_requested"] = True
                try:
                    case["capture"] = read_capture(JOB_PORT)
                finally:
                    case["print_control_exit_before_cleanup"] = click.poll()
                    if click.poll() is None:
                        click.kill()
                        click.wait(timeout=10)
            call("quit")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=10)
            token.unlink(missing_ok=True)


if sys.argv[1] == "gdi-control":
    gdi_control(sys.argv[2])
    sys.exit(0)

app, cli, kit, source, queue, port, output = sys.argv[1:]
JOB_PORT = Path(port)
evidence = Path(output) / "facts.json"
facts = {}
try:
    previous_default = win32print.GetDefaultPrinter()
except RuntimeError:
    previous_default = None
win32print.SetDefaultPrinter(queue)


def persist():
    evidence.write_text(json.dumps(facts, indent=2), encoding="utf-8")


def case(name, action):
    result = facts[name] = {}
    try:
        require(not JOB_PORT.exists(), "found an unexpected pre-existing file at the private port")
        action(result)
    except CheckFailure as error:
        # These diagnostics are from fixed test strings, never from native control data.
        result["failure"] = str(error)
    except Exception as error:
        result["failure"] = type(error).__name__
    finally:
        JOB_PORT.unlink(missing_ok=True)
        persist()


def probe(result):
    status = run_visible([kit, "probe-settings", queue], set_secure, result)
    require(status in {"comparison=unchanged", "comparison=changed", "comparison=removed", "comparison=no-input-private-settings"},
            "no recognized redacted driver comparison came back from the operator kit")
    result["round_trip"] = status


def control(result):
    receipt = run_visible([sys.executable, __file__, "gdi-control", queue], set_secure, result)
    require(re.fullmatch(r"receipt=[1-9][0-9]*", receipt), "no direct native job receipt")
    result["receipt"] = int(receipt.split("=", 1)[1])
    result["capture"] = read_capture(JOB_PORT)


try:
    case("driver_round_trip", probe)
    case("direct_gdi_secure", control)
    case("packaged_secure", lambda result: app_job(app, cli, source, queue, result, True))
    case("packaged_following_plain", lambda result: app_job(app, cli, source, queue, result, False))
finally:
    if previous_default:
        win32print.SetDefaultPrinter(previous_default)

compare = facts["comparison"] = {}
plain = facts["packaged_following_plain"].get("capture", {})
direct = facts["direct_gdi_secure"].get("capture", {})
packaged = facts["packaged_secure"].get("capture", {})
compare["ordinary_job_does_not_request_hold"] = plain.get("pcl_xl") is True and plain.get("hold") == "OFF" and plain.get("box_hold_type") == "PUBLIC"
compare["control_indicates_private_hold"] = direct.get("pcl_xl") is True and direct.get("hold") in {"ON", "STORE"} and direct.get("box_hold_type") in {"PRIVATE", "SECURE"}
compare["packaged_matches_control"] = compare["control_indicates_private_hold"] and packaged == direct
persist()
print(json.dumps(facts, indent=2))
require(all(compare.values()), "did not verify Secure Print isolation and a protected mode matching the direct driver")
