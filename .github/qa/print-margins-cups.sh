#!/usr/bin/env bash
set -euo pipefail
candidate=$(realpath "$1")
base=fixtures/crates/print/examples/print_acceptance/cups_capture.sh
anchor='timeout 20s "$harness" list | tee "$results/discovery.log"'
grep -Fxq "$anchor" "$base"
awk -v anchor="$anchor" '$0 == anchor { exit } { print }' "$base" > "$RUNNER_TEMP/cups-margins-setup.sh"
source "$RUNNER_TEMP/cups-margins-setup.sh" "$candidate" "$PWD/margins-output"
python3 - "$work/capture.ppd" <<'PY'
from pathlib import Path
import sys,re
p=Path(sys.argv[1]);s=p.read_text()
# Install two named A4 forms with the same physical size and different printable regions.
lines=[]
for line in s.splitlines():
    if re.match(r"^\*(PageSize|PageRegion|ImageableArea|PaperDimension) A4\.Fullbleed(?=[/:])",line):
        continue
    matching=re.match(r"^\*(PageSize|PageRegion|ImageableArea|PaperDimension) A4(?=[/:])",line)
    if matching:
        if matching[1]=="ImageableArea":
            line=re.sub(r'".*"', '"5 8 578 822"',line)
        lines.append(line)
        extra=re.sub(r" A4[^:]*:", " A4.Fullbleed/A4 Borderless:",line,count=1)
        if matching[1]=="ImageableArea":
            extra=re.sub(r'".*"', '"0 0 595 842"',extra)
        lines.append(extra)
    else:
        lines.append(line)
p.write_text("\n".join(lines)+"\n")
PY
lpadmin -h "$CUPS_SERVER" -p "$queue" -P "$work/capture.ppd" -o PageSize=A4
lpoptions -p "$queue/photo" -o PageSize=A4
/usr/bin/python3 .github/qa/print-margins-live.py "$candidate" "$queue" "$results" | tee "$results/comparison.json"

# The private scheduler above cannot expose its local PPD to the app. Install the same
# driver on the hosted machine's standard socket to exercise the readable PPD path too.
sudo -n systemctl start cups.service
system_socket=/run/cups/cups.sock
test -S "$system_socket"
system_queue="craft-measured-${GITHUB_RUN_ID}"
sudo -n lpadmin -h "$system_socket" -p "$system_queue" -v ipp://localhost:9/unused -P "$work/capture.ppd"
lpoptions -h "$system_socket" -p "$system_queue/photo" -o PageSize=A4
installed="/etc/cups/ppd/$system_queue.ppd"
sudo -n stat --format='%A %U %G' "$installed" | tee "$results/installed-driver-access.txt"
if [[ -r "$installed" ]]; then
    invoke=(env)
else
    # Keep the invoking user and its HOME. Only supply the installed driver's read group.
    invoke=(sudo -n -u "$(id -un)" -g "$(sudo -n stat --format='%G' "$installed")" env "HOME=$HOME")
fi
"${invoke[@]}" CUPS_SERVER="$system_socket" /usr/bin/python3 .github/qa/print-margins-ppd.py "$candidate" "$system_queue" "$installed" | tee "$results/named-ppd.json"
