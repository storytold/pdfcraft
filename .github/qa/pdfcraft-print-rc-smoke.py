"""Run the extracted Windows package with a four-page fixture and a private Windows queue."""
import json, os, secrets, socket, subprocess, sys, time
from pathlib import Path

bin_dir, output, queue = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
cli = bin_dir/"pdfcraft-cli.exe"
source = output/"four-pages.pdf"
objects = [b"<< /Type /Catalog /Pages 2 0 R >>", b"<< /Type /Pages /Count 4 /Kids [3 0 R 5 0 R 7 0 R 9 0 R] >>"]
for page in range(1,5):
    objects.append(f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 11 0 R >> >> /Contents {page*2+2} 0 R >>".encode())
    data=f"1 0 0 rg 72 300 90 45 re f 0 g BT /F1 24 Tf 72 500 Td (RC PAGE {page}) Tj ET\n".encode()
    objects.append(b"<< /Length %d >>\nstream\n"%len(data)+data+b"endstream")
objects.append(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
pdf=bytearray(b"%PDF-1.4\n");pos=[]
for i,obj in enumerate(objects,1):
    pos.append(len(pdf));pdf.extend(f"{i} 0 obj\n".encode()+obj+b"\nendobj\n")
start=len(pdf);pdf.extend(b"xref\n0 12\n0000000000 65535 f \n")
for off in pos: pdf.extend(f"{off:010} 00000 n \n".encode())
pdf.extend(f"trailer\n<< /Size 12 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n".encode());source.write_bytes(pdf)
def run(*args,timeout=60):
    return subprocess.run([str(cli),*map(str,args)],check=True,capture_output=True,text=True,timeout=timeout).stdout
print(run("--version"))
steps=[{"tool":"doc_open","args":{"path":str(source)}},{"tool":"doc_print","args":{"doc":1,"printer":queue,"grayscale":True}}]
script=output/"print.json";script.write_text(json.dumps(steps))
(output/"job-report.json").write_text(run("run","--script",script,"--report",timeout=120))
with socket.socket() as reserve:
    reserve.bind(("127.0.0.1",0));port=reserve.getsockname()[1]
token=Path(os.environ["RUNNER_TEMP"])/"print-rc-ui.token"
token.write_text(secrets.token_hex(32))
ctl=["ui","--control",str(port),"--control-token-file",str(token)]
proc=subprocess.Popen([str(bin_dir/"pdfcraft.exe"),"--control",str(port),"--control-token-file",str(token),str(source)])
try:
    end=time.monotonic()+120
    while True:
        try:
            state=run(*ctl,"inspect",timeout=8)
            break
        except (subprocess.CalledProcessError,subprocess.TimeoutExpired):
            if proc.poll() is not None or time.monotonic()>end: raise
            time.sleep(1)
    (output/"initial-inspect.json").write_text(state)
    run(*ctl,"command","id=print.dialog")
    end=time.monotonic()+20
    while True:
        panel=run(*ctl,"inspect")
        if "print" in panel.lower() and ("grayscale" in panel.lower() or "copies" in panel.lower()): break
        if time.monotonic()>end: raise RuntimeError("print dialog controls did not appear")
        time.sleep(0.5)
    (output/"print-inspect.json").write_text(panel)
    run(*ctl,"screenshot","--out",output/"print-dialog.png")
    run(*ctl,"quit")
finally:
    token.unlink(missing_ok=True)
    try:proc.wait(12)
    except subprocess.TimeoutExpired:proc.terminate();proc.wait(12)
