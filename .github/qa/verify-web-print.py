"""Verify the built PdfCraft web app through Chromium's real print preview and PDF output."""
import functools
import csv
import http.server
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import threading
import time

from PIL import Image, ImageGrab
from reportlab.pdfgen import canvas
from selenium import webdriver
from selenium.webdriver.chrome.service import Service
from selenium.webdriver.support.ui import WebDriverWait


SITE = Path("qa-site").resolve()
RESULTS = Path("browser-capture").resolve()
RED = (220, 40, 50)
BLUE = (25, 55, 215)


def fixture():
    source = SITE / "source.pdf"
    pdf = canvas.Canvas(str(source), pagesize=(612, 792))
    for color in ((65, 65, 65), RED, BLUE):
        pdf.setFillColorRGB(*(channel / 255 for channel in color))
        pdf.rect(165, 250, 282, 292, fill=1, stroke=0)
        pdf.showPage()
    pdf.save()
    for mode in ("low", "none"):
        subprocess.run(["qpdf", "--encrypt", "", "qa-fixture-owner", "256", f"--print={mode}", "--",
                        source, SITE / f"{mode}.pdf"], check=True)
        (RESULTS / f"{mode}-permissions.txt").write_text(
            subprocess.check_output(["qpdf", "--show-encryption", SITE / f"{mode}.pdf"], text=True))


def command(driver, method, params=None):
    # The opt-in control channel consumes requests on an app frame, which an idle
    # web canvas does not schedule. Pointer motion wakes the existing input path.
    stop = threading.Event()

    def wake_canvas():
        x = 1190
        while not stop.wait(0.15):
            subprocess.run(["xdotool", "mousemove", str(x), "350"], check=True)
            x = 1191 if x == 1190 else 1190

    input_thread = threading.Thread(target=wake_canvas)
    input_thread.start()
    try:
        return driver.execute_async_script("""
            const [method, params, receive] = arguments;
            window.pdfcraft.request(method, params).then(
                result => receive({ok:true, result}), error => receive({ok:false, error:String(error)}));
            """, method, params or {})
    finally:
        stop.set()
        input_thread.join()


def result(driver, method, params=None):
    reply = command(driver, method, params)
    assert reply.get("ok"), (method, reply)
    return reply.get("result")


def open_app(driver, url, mode):
    driver.get(f"{url}/?control&file=/{mode}.pdf")
    wait = WebDriverWait(driver, 90)
    wait.until(lambda browser: browser.execute_script("return typeof window.pdfcraft?.request === 'function'"))
    wait.until(lambda browser: result(browser, "ui.state").get("active"))
    (RESULTS / f"{mode}-state.json").write_text(json.dumps(result(driver, "ui.state"), indent=2))


def choose_print(driver, selected=None):
    if selected is not None:
        result(driver, "ui.set", {"key": "select", "value": str(selected)})
        active = result(driver, "ui.state")["active"]
        assert active["selected_pages"] == [selected], active
    result(driver, "ui.command", {"id": "print.dialog"})
    # HostedPrint has no control key. Let the input path present the dialog,
    # then find its visible Print button directly on the browser's surface.
    result(driver, "ui.state")
    screenshot = ImageGrab.grab()
    screenshot.save(RESULTS / f"dialog-{selected or 'denied'}.png")
    words = csv.DictReader(io.StringIO(recognize(screenshot, ("tsv",))), delimiter="\t")
    buttons = [
        row for row in words if row.get("text") == "Print"
        and int(row["left"]) > screenshot.width * 0.65 and int(row["top"]) > screenshot.height * 0.8
    ]
    assert len(buttons) == 1, buttons
    button, = buttons
    x = int(button["left"]) + int(button["width"]) // 2
    y = int(button["top"]) + int(button["height"]) // 2
    subprocess.run(["xdotool", "mousemove", str(x), str(y), "click", "1"], check=True)


def recognize(image, config=()):
    encoded = io.BytesIO()
    image.save(encoded, format="PNG")
    return subprocess.check_output(
        ["tesseract", "stdin", "stdout", "--psm", "11", *config], input=encoded.getvalue()).decode()


def preview(name, color):
    deadline = time.monotonic() + 55
    while True:
        screenshot = ImageGrab.grab().convert("RGB")
        count = sum(max(abs(a - b) for a, b in zip(pixel, color)) < 18
                    for pixel in screenshot.resize((320, 240)).getdata())
        if count > 300:
            words = recognize(screenshot.crop((screenshot.width // 2, 0, screenshot.width, screenshot.height))).lower()
            if "destination" in words and "save as pdf" in words:
                screenshot.save(RESULTS / f"{name}.png")
                print(f"{name}: native Save as PDF preview, {count} matching pixels", flush=True)
                return
        if time.monotonic() > deadline:
            screenshot.save(RESULTS / f"{name}-timeout.png")
            raise TimeoutError(f"{name}: {count} matching pixels")
        time.sleep(0.35)


def key(name):
    subprocess.run(["xdotool", "key", name], check=True)


def pdf_files():
    return set(RESULTS.glob("*.pdf"))


def save_pdf():
    key("Return")
    picker = False
    deadline = time.monotonic() + 55
    while time.monotonic() < deadline:
        files = pdf_files()
        assert len(files) <= 1, files
        if files:
            path, = files
            if path.read_bytes().rstrip().endswith(b"%%EOF"):
                return path.rename(RESULTS / "retry-captured.pdf")
        if not picker:
            title = subprocess.check_output(["xdotool", "getwindowfocus", "getwindowname"], text=True)
            image = io.BytesIO()
            ImageGrab.grab().save(image, format="PNG")
            words = subprocess.check_output(["tesseract", "stdin", "stdout", "--psm", "6"], input=image.getvalue()).decode()
            if "save" in title.lower() or ("Name:" in words and "Save" in words):
                picker = True
                key("ctrl+l")
                subprocess.run(["xdotool", "type", "--clearmodifiers", str(RESULTS / "retry.pdf")], check=True)
                key("Return")
        time.sleep(0.3)
    raise TimeoutError("no complete retry PDF")


def verify_pdf(path):
    info = subprocess.check_output(["pdfinfo", path], text=True)
    (RESULTS / "retry.pdfinfo").write_text(info)
    assert next(int(line.split()[1]) for line in info.splitlines() if line.startswith("Pages:")) == 1, info
    prefix = RESULTS / "retry-page"
    subprocess.run(["pdftoppm", "-r", "36", "-singlefile", "-png", path, prefix], check=True)
    with Image.open(prefix.with_suffix(".png")) as image:
        actual = image.convert("RGB").getpixel((image.width // 2, image.height // 2))
    assert max(abs(a - b) for a, b in zip(actual, BLUE)) < 20, actual
    print(f"One selected sheet rendered at center RGB {actual}", flush=True)


def denied_print(driver):
    choose_print(driver)
    deadline = time.monotonic() + 15
    while True:
        screenshot = ImageGrab.grab()
        words = recognize(screenshot).replace("’", "'")
        if "don't allow printing" in " ".join(words.lower().split()):
            screenshot.save(RESULTS / "print-denied.png")
            (RESULTS / "print-denied.txt").write_text(words)
            assert not driver.execute_script("return !!document.querySelector('iframe[srcdoc]')")
            assert len(pdf_files()) == 1
            print("PdfCraft reported that the document's security settings don't allow printing", flush=True)
            return
        if time.monotonic() > deadline:
            raise TimeoutError(words)
        time.sleep(0.35)


def main():
    RESULTS.mkdir()
    fixture()
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=SITE)
    os.environ["CUPS_SERVER"] = str(RESULTS / "absent-cups.sock")
    options = webdriver.ChromeOptions()
    for argument in ("--no-first-run", "--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader",
                     "--window-position=0,0", "--window-size=1440,1070", "--lang=en-US"):
        options.add_argument(argument)
    options.add_experimental_option("prefs", {
        "download.default_directory": str(RESULTS),
        "savefile.default_directory": str(RESULTS),
        "printing.print_preview_sticky_settings.appState": json.dumps({
            "version": 2, "recentDestinations": [{"id": "Save as PDF", "origin": "local"}],
            "selectedDestinationId": "Save as PDF",
        }),
    })
    options.set_capability("goog:loggingPrefs", {"browser": "ALL"})
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}"
        with webdriver.Chrome(options=options, service=Service(shutil.which("chromedriver"))) as driver:
            print("Chrome", driver.capabilities["browserVersion"], flush=True)
            try:
                open_app(driver, url, "low")
                choose_print(driver, 2)
                preview("selected-red", RED)
                key("Escape")
                WebDriverWait(driver, 20).until(
                    lambda browser: not browser.execute_script("return !!document.querySelector('iframe[srcdoc]')"))
                assert not pdf_files()
                ImageGrab.grab().save(RESULTS / "cancelled-red.png")
                choose_print(driver, 3)
                preview("retry-blue", BLUE)
                verify_pdf(save_pdf())
                open_app(driver, url, "none")
                denied_print(driver)
            finally:
                ImageGrab.grab().save(RESULTS / "last-screen.png")
                (RESULTS / "browser-log.json").write_text(json.dumps(driver.get_log("browser"), indent=2))


if __name__ == "__main__":
    main()
