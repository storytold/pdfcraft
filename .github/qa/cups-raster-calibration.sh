#!/usr/bin/env bash
set -euo pipefail
mkdir raster-result
root="$PWD/raster-result"
cc -Wall -Wextra -Werror .github/qa/measure-pwg.c -lcups -o "$RUNNER_TEMP/measure-pwg"
# Preserve the known 3 mm hard margins on A4, now using the distro's PDF -> PWG raster filters.
ppd=/usr/share/ppd/cupsfilters/Generic-PDF_Printer-PDF.ppd
sed -E '/^\*ImageableArea A4[/:]/s/"[^"]+"/"8.5 8.5 586.8 833.4"/' "$ppd" > "$root/device.ppd"
grep -Eq '^\*ImageableArea A4[/:].*"8.5 8.5 586.8 833.4"' "$root/device.ppd"
for mode in legacy exact fit; do
    setting=$(jq -er .job_scaling "captured/$mode-attributes.json")
    cupsfilter -p "$root/device.ppd" -i application/pdf -m image/pwg-raster \
        -o media=A4 -o "print-scaling=$setting" -o print-color-mode=color -o ColorModel=RGB \
        -o Resolution=300dpi captured/calibration.pdf > "$RUNNER_TEMP/$mode.pwg" 2> "$root/$mode-filter.log" || { cat "$root/$mode-filter.log"; exit 1; }
    "$RUNNER_TEMP/measure-pwg" "$RUNNER_TEMP/$mode.pwg" | tee "$root/$mode-mm.txt"
done
python3 - "$root" <<'PY'
from pathlib import Path
import sys
p=Path(sys.argv[1])
m={x:float((p/f"{x}-mm.txt").read_text()) for x in ["legacy","exact","fit"]}
print("Measured red bar in mm",m)
assert abs(m["exact"]-100)<0.6,m
PY
