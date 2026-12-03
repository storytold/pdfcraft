"""Verify raw Windows PostScript and decode its numbered sheets independently."""
import hashlib
import json
from pathlib import Path
import re
import subprocess


ROOT = Path("captured-postscript")
VERIFY = Path("shared/crates/print/examples/print_acceptance/verify.py")
CASES = {"baseline": [1, 2, 3, 4], "range": [2, 4]}


def verify(folder, case, expected, grayscale):
    raw = folder / f"{case}.prn"
    captured = raw.read_bytes()
    # A printer may wrap the PostScript in PJL. Keep the spool bytes intact and
    # pass only its DSC document to the independent interpreter.
    start = captured.find(b"%!PS-Adobe-")
    end = captured.rfind(b"%%EOF")
    assert 0 <= start < end, f"{raw}: PostScript header or EOF missing"
    payload = captured[start:end + len(b"%%EOF")] + b"\n"
    pages = re.findall(rb"^%%Page:[ \t]+[^\r\n]*[ \t]+([0-9]+)[ \t]*\r?$", payload, flags=re.MULTILINE)
    declared = re.findall(rb"^%%Pages:[ \t]+([0-9]+)(?:[ \t][^\r\n]*)?\r?$", payload, flags=re.MULTILINE)
    assert [int(page) for page in pages] == list(range(1, len(expected) + 1)), (raw, pages)
    assert declared and all(int(n) == len(expected) for n in declared), (raw, declared)
    assert re.search(rb"^%%Trailer[ \t]*\r?$", payload, flags=re.MULTILINE), raw
    summary = {
        "sha256": hashlib.sha256(captured).hexdigest(),
        "bytes": len(captured),
        "postscript": payload.splitlines()[0].decode("ascii"),
        "prefix_bytes": start,
        "declared_pages": [int(n) for n in declared],
        "page_ordinals": [int(page) for page in pages],
    }
    (folder / f"{case}-dsc.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(f"{raw}: {summary}", flush=True)

    document = folder / f"{case}.ps"
    document.write_bytes(payload)
    pdf = folder / f"{case}-rendered.pdf"
    subprocess.run(
        ["gs", "-q", "-dSAFER", "-dBATCH", "-dNOPAUSE", "-sDEVICE=pdfwrite", f"-sOutputFile={pdf}", document],
        check=True, timeout=60,
    )
    subprocess.run(
        ["python3", VERIFY, pdf, *map(str, expected), *(["--gray"] if grayscale else [])],
        check=True, timeout=180,
    )
    info = subprocess.check_output(["pdfinfo", pdf], text=True)
    (folder / f"{case}.pdfinfo").write_text(info)


def main():
    for model in ("ps-class", "imagesetter"):
        folder = ROOT / model
        configuration = json.loads((folder / "configuration.json").read_text(encoding="utf-8-sig"))
        for case, expected in CASES.items():
            verify(folder, case, expected, grayscale=configuration["Color"] is False)


if __name__ == "__main__":
    main()
