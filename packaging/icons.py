#!/usr/bin/env python3
"""Regenerate the BoldPDF app icons from the BOLD logo (docs/brand/bold-logo.png).

The logo is placed on a white rounded tile. Outputs, all in assets/app-icon/:
  pdfcraft.svg / pdfcraft-small.svg   master tile (the PNG tile embedded, for places that want SVG)
  pdfcraft-1024.png                   1024 px on Apple's icon grid (824 px body, transparent margin)
  pdfcraft.ico                        Windows, 16-256 px
  pdfcraft.icns                       macOS, 16-1024 px
  hicolor/<n>x<n>/apps/<id>.png       Linux, 16-512 px; hicolor/scalable/apps/<id>.svg
File names stay as upstream's so build scripts and packaging need no change.
The Windows PDF *document* icon (pdfcraft-document.*) is left alone.

Needs Pillow. After running it, update the sha256 values in ATTRIBUTION.toml, then
`cargo xtask assets --write`.

    python3 packaging/icons.py
"""
import base64
import io
import pathlib

from PIL import Image, ImageDraw

ROOT = pathlib.Path(__file__).resolve().parent.parent
LOGO = ROOT / "docs/brand/bold-logo.png"
OUT = ROOT / "assets/app-icon"
APP_ID = "nyc.boldmechanical.boldpdf"
SS = 4  # supersampling for the tile's rounded corners


def tile(size: int) -> Image.Image:
    """A full-bleed rounded tile (rx = 112/512 of the side, like upstream) with the logo centred."""
    big = size * SS
    canvas = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    mask = Image.new("L", (big, big), 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, big - 1, big - 1), radius=round(big * 112 / 512), fill=255)
    face = Image.new("RGBA", (big, big), (255, 255, 255, 255))
    # A hairline edge so the white tile still reads on white backgrounds.
    ImageDraw.Draw(face).rounded_rectangle(
        (0, 0, big - 1, big - 1), radius=round(big * 112 / 512), outline=(200, 204, 210, 255), width=max(SS, big // 128)
    )
    logo = Image.open(LOGO).convert("RGBA")
    logo = logo.crop(logo.getbbox())
    inner = round(big * 0.86)
    scale = min(inner / logo.width, inner / logo.height)
    logo = logo.resize((max(1, round(logo.width * scale)), max(1, round(logo.height * scale))), Image.LANCZOS)
    face.alpha_composite(logo, ((big - logo.width) // 2, (big - logo.height) // 2))
    canvas.paste(face, (0, 0), mask)
    return canvas.resize((size, size), Image.LANCZOS)


def mac(size: int) -> Image.Image:
    """Apple's grid: an 824/1024 body centred on a transparent canvas."""
    body = round(size * 824 / 1024)
    c = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    c.alpha_composite(tile(body), ((size - body) // 2, (size - body) // 2))
    return c


def png_bytes(im: Image.Image) -> bytes:
    b = io.BytesIO()
    im.save(b, "PNG", optimize=True)
    return b.getvalue()


def svg(size: int) -> str:
    data = base64.b64encode(png_bytes(tile(size))).decode()
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" width="512" height="512">'
        f'<image width="512" height="512" href="data:image/png;base64,{data}"/></svg>\n'
    )


def ico(path: pathlib.Path) -> None:
    import struct

    blobs = [png_bytes(tile(s)) for s in (16, 20, 24, 32, 40, 48, 64, 128, 256)]
    head = struct.pack("<HHH", 0, 1, len(blobs))
    entries, data, offset = b"", b"", 6 + 16 * len(blobs)
    for b in blobs:
        w, h = struct.unpack(">II", b[16:24])
        entries += struct.pack("<BBBBHHII", w % 256, h % 256, 0, 0, 1, 32, len(b), offset)
        data += b
        offset += len(b)
    path.write_bytes(head + entries + data)


def main() -> None:
    (OUT / "pdfcraft.svg").write_text(svg(512))
    (OUT / "pdfcraft-small.svg").write_text(svg(256))
    (OUT / "pdfcraft-1024.png").write_bytes(png_bytes(mac(1024)))
    for s in (16, 24, 32, 48, 64, 128, 256, 512):
        d = OUT / f"hicolor/{s}x{s}/apps"
        d.mkdir(parents=True, exist_ok=True)
        (d / f"{APP_ID}.png").write_bytes(png_bytes(tile(s)))
    d = OUT / "hicolor/scalable/apps"
    d.mkdir(parents=True, exist_ok=True)
    (d / f"{APP_ID}.svg").write_text(svg(512))
    ico(OUT / "pdfcraft.ico")
    mac(1024).save(OUT / "pdfcraft.icns", sizes=[(16, 16), (32, 32), (64, 64), (128, 128), (256, 256), (512, 512), (1024, 1024)])
    print(f"icons written to {OUT}")


if __name__ == "__main__":
    main()
