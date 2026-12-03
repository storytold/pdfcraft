"""Check all registered package-output sheets and their grayscale control independently."""
import importlib.util
from pathlib import Path
import subprocess
import sys

spec = importlib.util.spec_from_file_location("postscript", Path(__file__).with_name("verify-windows-postscript.py"))
postscript = importlib.util.module_from_spec(spec)
spec.loader.exec_module(postscript)

root = Path("captured-pdfcraft-rc-v3")
fixture = root / "source.pdf"
subprocess.run([sys.executable, postscript.VERIFY, fixture, "1", "2", "3", "4"], check=True)
failures = []
for case, expected, gray in (
    ("color", [1, 2, 3, 4], False),
    ("gray", [1, 2, 3, 4], True),
    ("color-range", [2, 4], False),
):
    folder = root / "imagesetter"
    try:
        # A file destination bypasses the Windows-only grayscale spooler copy.
        subprocess.run([sys.executable, postscript.VERIFY, folder / f"{case}-layout.pdf", *map(str, expected)], check=True)
        postscript.verify(folder, case, expected, expected_gray=gray, resolution=600)
    except (AssertionError, OSError, ValueError, subprocess.SubprocessError) as error:
        failures.append(f"{case}: {error}")
try:
    postscript.verify(root / "imagesetter" / "installed", "gray", [1, 2, 3, 4], expected_gray=True, resolution=600)
except (AssertionError, OSError, ValueError, subprocess.SubprocessError) as error:
    failures.append(f"installed/gray: {error}")
if failures:
    raise SystemExit("\n".join(failures))
