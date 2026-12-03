from pathlib import Path
import json
import sys

def sheet(path):
    length = 100 * 72 / 25.4
    ink = f"1 0 0 rg 120 400 {length:.8f} 5 re f\n".encode()
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595.27559 841.88976] /Resources << >> /Contents 4 0 R >>",
        b"<< /Length %d >>\nstream\n" % len(ink) + ink + b"endstream",
    ]
    doc = bytearray(b"%PDF-1.4\n")
    offsets = []
    for i, obj in enumerate(objects,1):
        offsets.append(len(doc)); doc.extend(f"{i} 0 obj\n".encode() + obj + b"\nendobj\n")
    start = len(doc)
    doc.extend(b"xref\n0 5\n0000000000 65535 f \n")
    for pos in offsets: doc.extend(f"{pos:010} 00000 n \n".encode())
    doc.extend(f"trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n".encode())
    path.write_bytes(doc)

def inspect(path):
    magic,w,h,top,raw=path.read_bytes().split(maxsplit=4)
    w,h=int(w),int(h)
    assert magic==b"P6" and top==b"255" and len(raw)==3*w*h
    spans=[]
    for y in range(h):
        row=raw[3*y*w:3*(y+1)*w]
        xx=[i for i in range(w) if row[i*3]>180 and max(row[i*3+1:i*3+3])<80]
        if xx: spans.append(xx[-1]-xx[0]+1)
    assert spans, path
    return max(spans)*25.4/144

if __name__=="__main__":
    if sys.argv[1]=="make":
        sheet(Path(sys.argv[2]))
    else:
        folder=Path(sys.argv[2])
        measured={case: inspect(folder/f"{case}.ppm") for case in ("legacy","exact","fit")}
        print(json.dumps(measured,indent=2))
        assert abs(measured["exact"]-100)<0.6, measured
