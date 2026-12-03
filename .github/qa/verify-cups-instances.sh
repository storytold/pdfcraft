#!/usr/bin/env bash
set -euxo pipefail
export LC_ALL=C PATH="/usr/sbin:$PATH"
if [[ $1 == setup ]]; then
mkdir results
test -n "$RUNNER_TEMP"
work=$(mktemp -d "$RUNNER_TEMP/cups-presets.XXXXXX")
capture=$(sudo mktemp -d /var/spool/cups/pdfcraft-media.XXXXXX)
sudo install -m 0600 /dev/null "$capture/label.pdf"
sudo install -m 0600 /dev/null "$capture/office.pdf"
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
for key, label, values in [('MediaType','Media type',['Plain','Glossy']),('InputSlot','Paper tray',['Auto','Labels'])]:
    assert not any(line.startswith('*OpenUI *'+key+'/') for line in out)
    out.extend(['*OpenUI *'+key+'/'+label+': PickOne', '*Default'+key+': '+values[0]])
    out.extend('*'+key+' '+v+'/'+v+': ""' for v in values)
    out.append('*CloseUI: *'+key)
Path(sys.argv[2]).write_text('\n'.join(out)+'\n')
PY
sudo lpadmin -p CraftLabel -E -v "file:$capture/label.pdf" -P "$work/label.ppd" -o PageSize=A4
sudo lpadmin -p CraftOffice -E -v "file:$capture/office.pdf" -P "$ppd" -o PageSize=A4
sudo chmod o+x /etc/cups/ppd
sudo chmod a+r /etc/cups/ppd/Craft{Label,Office}.ppd
export HOME="$work/user"
mkdir -p "$HOME/.cups"
lpoptions -p CraftLabel/Card -o PageSize=CraftCard -o MediaType=Glossy -o InputSlot=Labels
lpoptions -p CraftLabel/Letter -o PageSize=Letter -o MediaType=Plain -o InputSlot=Auto
echo "QA_CUPS_WORK=$work" >> "$GITHUB_ENV"
echo "QA_CAPTURE=$capture" >> "$GITHUB_ENV"
exit 0
fi
trap 'rc=$?; if [[ $rc != 0 ]]; then lpstat -t; lpstat -W all -l -o; sudo tail -n 100 /var/log/cups/error_log; fi' EXIT
work=$QA_CUPS_WORK
capture=$QA_CAPTURE
export HOME="$work/user"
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
    if sudo test -s "$capture/$port.pdf" && lpstat -W completed -o "${dest%%/*}" | awk -v id="$job" '$1==id{found=1} END{exit !found}'; then break; fi
    sleep 1
  done
  lpstat -W completed -o "${dest%%/*}" | awk -v id="$job" '$1==id{found=1} END{exit !found}'
  sudo cat "$capture/$port.pdf" > "results/$name.pdf"
  sudo install -m 0600 /dev/null "$capture/$port.pdf"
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
# Simulate a normal desktop user without permission to open the server PPD.
sudo chmod 600 /etc/cups/ppd/CraftLabel.ppd
test ! -r /etc/cups/ppd/CraftLabel.ppd
timeout 45 target/debug/examples/queue_instance options CraftLabel/Card Glossy Labels | tee results/card-driver-options.log
timeout 45 target/debug/examples/queue_instance options CraftLabel/Letter Plain Auto | tee results/letter-driver-options.log
