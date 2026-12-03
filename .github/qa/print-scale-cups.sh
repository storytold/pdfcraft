#!/usr/bin/env bash
set -euo pipefail
candidate=$(realpath "$1")
base=fixtures/crates/print/examples/print_acceptance/cups_capture.sh
anchor='timeout 20s "$harness" list | tee "$results/discovery.log"'
grep -Fxq "$anchor" "$base"
awk -v anchor="$anchor" '$0 == anchor { exit } { print }' "$base" > "$RUNNER_TEMP/cups-scale-setup.sh"
source "$RUNNER_TEMP/cups-scale-setup.sh" "$candidate" "$PWD/scale-output"
# Both filter generations see the same calibrated A4 target and 3 mm unprintable edges.
sed -Ei '/^\*ImageableArea A4[/:]/s/"[^"]+"/"8.5 8.5 586.8 833.4"/' "$work/capture.ppd"
grep -Eq '^\*ImageableArea A4[/:].*"8.5 8.5 586.8 833.4"' "$work/capture.ppd"
lpadmin -h "$CUPS_SERVER" -p "$queue" -P "$work/capture.ppd" -o PageSize=A4 -o print-scaling-default=auto
python3 .github/qa/print-scale-calibration.py make "$results/calibration.pdf"
for mode in legacy exact fit; do
    sudo -n install -m 0600 /dev/null "$capture"
    if [[ $mode == legacy ]]; then
        lp -d "$queue" -o media=A4 -o fit-to-page=false "$results/calibration.pdf" | tee "$results/$mode-receipt.txt"
    else
        "$candidate" "$queue" "$results/calibration.pdf" "$mode" | tee "$results/$mode-receipt.txt"
    fi
    id=$(sed -nE 's/.*craft-print-capture-([0-9]+).*/\1/p' "$results/$mode-receipt.txt")
    [[ "$id" =~ ^[0-9]+$ ]]
    for tick in {1..60}; do
        if lpstat -W completed -o "$queue" | awk -v id="$queue-$id" '$1==id {ok=1} END{exit !ok}' && sudo -n test -s "$capture"; then
            sudo -n cat "$capture" > "$results/$mode.pdf"
            break
        fi
        sleep 1
    done
    test -s "$results/$mode.pdf"
    /usr/bin/python3 - "$queue" "$id" "$mode" <<'PY' | tee "$results/$mode-attributes.json"
import cups,json,sys
q,job,mode=sys.argv[1:]
client=cups.Connection()
printer=client.getPrinterAttributes(q)
attributes=client.getJobAttributes(int(job))
default=printer.get('print-scaling-default')
actual=attributes.get('print-scaling')
print(json.dumps({'queue_default':default,'job_scaling':actual,'job_id':job,'job_state':attributes.get('job-state')}))
assert default=='auto' and attributes.get('job-state')==9
if mode!='legacy':
    assert actual=={'exact':'none','fit':'auto-fit'}[mode],attributes
PY
    pdftoppm -r 144 -singlefile "$results/$mode.pdf" "$results/$mode"
done
python3 .github/qa/print-scale-calibration.py measure "$results" | tee "$results/measurements-mm.json"
