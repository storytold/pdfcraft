"""Produce matched three-page PDFs exercising text/font and raster-only spool content."""
from pathlib import Path
import zlib
from PIL import Image, ImageDraw, ImageFont

def make(kind):
    objects = []
    def obj(value):
        objects.append(value)
        return len(objects)
    def stream(attributes, data):
        return b"<< " + attributes + b" /Length " + str(len(data)).encode() + b" >>\nstream\n" + data + b"\nendstream"
    obj(b"<< /Type /Catalog /Pages 2 0 R >>")
    obj(b"")
    if kind == "long":
        font = obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
    pages = []
    count = 104 if kind == "long" else 1
    for i in range(1,count+1):
        lines = [f"RC PAGE {i}", f"Invoice item {i} of {count}", "Office print comparison"]
        if kind == "long":
            resources = f"/Font << /F1 {font} 0 R >>"
            commands = "BT /F1 24 Tf 72 650 Td " + " 0 -45 Td ".join(f"({line}) Tj" for line in lines) + " ET"
        else:
            image = Image.new("L", (5100,6600), 255)
            draw = ImageDraw.Draw(image)
            face = ImageFont.truetype("arial.ttf",200)
            for y,line in enumerate(lines):
                draw.text((600,1183+375*y),line,fill=0,font=face,anchor="ls")
            image_id = obj(stream(b"/Type /XObject /Subtype /Image /Width 5100 /Height 6600 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode", zlib.compress(image.tobytes())))
            resources = f"/XObject << /Im {image_id} 0 R >>"
            commands = "q 612 0 0 792 0 0 cm /Im Do Q"
        content = obj(stream(b"",commands.encode()))
        pages.append(obj(f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << {resources} >> /Contents {content} 0 R >>".encode()))
    kids = " ".join(f"{page} 0 R" for page in pages)
    objects[1] = f"<< /Type /Pages /Count {count} /Kids [{kids}] >>".encode()
    data=bytearray(b"%PDF-1.4\n")
    offsets=[0]
    for i, contents in enumerate(objects,1):
        offsets.append(len(data))
        data.extend(f"{i} 0 obj\n".encode()+contents+b"\nendobj\n")
    start=len(data)
    data.extend(f"xref\n0 {len(offsets)}\n0000000000 65535 f \n".encode())
    for offset in offsets[1:]:
        data.extend(f"{offset:010} 00000 n \n".encode())
    data.extend(f"trailer\n<< /Size {len(offsets)} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n".encode())
    Path(f"captures/{kind}.pdf").write_bytes(data)

for kind in ["long", "raster"]:
    make(kind)
