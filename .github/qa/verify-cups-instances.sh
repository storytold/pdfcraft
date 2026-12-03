#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C PATH="/usr/sbin:$PATH"
mkdir results
test -n "$RUNNER_TEMP"
work=$(mktemp -d "$RUNNER_TEMP/cups-presets.XXXXXX")
capture=$(mktemp -d /tmp/pdfcraft-media.XXXXXX)
sudo chown lp:lp "$capture"
sudo chmod 755 "$capture"
ppd=/usr/share/ppd/cupsfilters/Generic-PDF_Printer-PDF.ppd
test -s "$ppd"
# Only these ephemeral runner queues may use the capture port.
echo 'FileDevice Yes' | sudo tee -a /etc/cups/cups-files.conf >/dev/null
sudo systemctl restart cups
python3 - "$ppd" "$work/label.ppd" <<'PY'
from pathlib import Path
import sys
entries={'PageSize':'"<</PageSize[288 432]>>setpagedevice"', 'PageRegion':'"<</PageSize[288 432]>>setpagedevice"', 'PaperDimension':'"288 432"', 'ImageableArea':'"0 0 288 432"'}
out=[]
for line in Path(sys.argv[1]).read_text().splitlines():
    out.append(line)
    for field in list(entries):
        if line.startswith('*'+field+' Letter/') or line.startswith('*'+field+' Letter:'):
            out.append('*'+field+' CraftCard/Craft Card: '+entries.pop(field))
assert not entries,entries
Path(sys.argv[2]).write_text('\n'.join(out)+'\n')
PY
lpadmin -p CraftLabel -E -v "file://$capture/label.pdf" -P "$work/label.ppd" -o PageSize=A4
lpadmin -p CraftOffice -E -v "file://$capture/office.pdf" -P "$ppd" -o PageSize=A4
sudo chmod a+r /etc/cups/ppd/Craft{Label,Office}.ppd
export HOME="$work/user"
mkdir -p "$HOME/.cups"
lpoptions -p CraftLabel/Card -o PageSize=CraftCard
lpoptions -p CraftLabel/Letter -o PageSize=Letter
for pair in 'CraftLabel/Card 288 432 label card' 'CraftOffice 595 842 office office' 'CraftLabel/Letter 612 792 label letter' 'CraftLabel/Card 288 432 label restored'; do
  read -r dest width height port name <<< "$pair"
  /usr/bin/python3 - "$width" "$height" "$work/input.pdf" <<'PY'
import sys
from reportlab.pdfgen import canvas
c=canvas.Canvas(sys.argv[3],pagesize=tuple(map(int,sys.argv[1:3])))
c.setFillColorRGB(1,0,0)
c.rect(30,40,90,90,fill=1,stroke=0)
c.showPage()
c.save()
PY
  timeout 45 target/debug/examples/queue_instance "$dest" "$width" "$height" "$work/input.pdf" | tee "results/$name.log"
  job=$(sed -nE 's/.*request id is ([A-Za-z]+-[0-9]+).*/\1/p' "results/$name.log")
  test -n "$job"
  for i in {1..60}; do
    if test -s "$capture/$port.pdf" && lpstat -W completed -o "${dest%%/*}" | awk -v id="$job" '$1==id{found=1} END{exit !found}'; then break; fi
    sleep 1
  done
  lpstat -W completed -o "${dest%%/*}" | awk -v id="$job" '$1==id{found=1} END{exit !found}'
  sudo cat "$capture/$port.pdf" > "results/$name.pdf"
  sudo rm -- "$capture/$port.pdf"
  pdfinfo "results/$name.pdf" > "results/$name.info"
  pdftoppm -r 72 -singlefile -png "results/$name.pdf" "$work/page"
  /usr/bin/python3 - "$width" "$height" "results/$name.info" "$work/page.png" <<'PY'
import re,sys
from PIL import Image
info=open(sys.argv[3]).read()
assert re.search(r'^Pages:\s+1$',info,re.M)
dims=re.search(r'^Page size:\s+([\d.]+) x ([\d.]+) pts',info,re.M)
assert dims and all(abs(float(a)-float(b))<1 for a,b in zip(sys.argv[1:3],dims.groups())),info
img=Image.open(sys.argv[4]).convert('RGB')
red=sum(1 for r,g,b in img.getdata() if r>200 and g<70 and b<70)
assert red>=4000, red
print('verified',dims.groups(),red,'red pixels')
PY
done
