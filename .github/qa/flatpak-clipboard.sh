#!/bin/bash
set -euo pipefail
export XDG_RUNTIME_DIR="$(mktemp -d)"
export WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman LIBGL_ALWAYS_SOFTWARE=1
export XDG_CURRENT_DESKTOP=sway XDG_SESSION_TYPE=wayland
trap 'tail -n 40 /tmp/pdfcraft.out /tmp/clipboard-sway.out || true' EXIT
echo 'output * mode 1280x900' > "$RUNNER_TEMP/sway.conf"
sway -c "$RUNNER_TEMP/sway.conf" >/tmp/clipboard-sway.out 2>&1 &
for i in $(seq 100); do compgen -G "$XDG_RUNTIME_DIR/sway-ipc*.sock" >/dev/null && break; sleep .2; done
export SWAYSOCK="$(ls "$XDG_RUNTIME_DIR"/sway-ipc*.sock | head -1)"
export WAYLAND_DISPLAY="$(basename "$(find "$XDG_RUNTIME_DIR" -type s -name 'wayland-*' | head -1)")"
[ -n "$WAYLAND_DISPLAY" ]
dbus-update-activation-environment WAYLAND_DISPLAY XDG_RUNTIME_DIR XDG_CURRENT_DESKTOP
export CLIP_DIR="$HOME/Documents"
mkdir -p "$CLIP_DIR"
/usr/bin/python3 - <<'PY'
import os
from reportlab.pdfgen.canvas import Canvas
p = Canvas(os.path.join(os.environ['CLIP_DIR'], 'clipboard-source.pdf'))
p.drawString(100,600,'PdfCraft outbound seat probe')
p.save()
PY
export PDFCRAFT_CONTROL_TOKEN="$(openssl rand -hex 32)"
flatpak run --filesystem="$CLIP_DIR:ro" --env=PDFCRAFT_CONTROL_TOKEN="$PDFCRAFT_CONTROL_TOKEN" --env=PDFCRAFT_RENDERER=gl ai.storyteller.pdfcraft --new-window "$CLIP_DIR/clipboard-source.pdf" >/tmp/pdfcraft.out 2>&1 &
for i in $(seq 80); do
  swaymsg -t get_tree | jq -e '..|objects|select(.focused == true and (.app_id // ""|ascii_downcase|contains("pdfcraft")))' >/dev/null && break
  sleep 1
done
swaymsg -t get_tree | jq '..|objects|select(.app_id != null)|{name,app_id,focused}'
sleep 3
swaymsg -t get_tree | jq -e '..|objects|select(.focused == true and (.name // ""|contains("clipboard-source.pdf")))'
chord() { wtype -M ctrl -k "$1" -m ctrl; sleep .6; }
printf 'preexisting external contents' | wl-copy
chord a
chord c
out="$(timeout 8 wl-paste -n || true)"
printf 'Document copy yielded <%s>\n' "$out"
out_ok=0
[[ "$out" == *'PdfCraft outbound seat probe'* ]] && out_ok=1
chord f
printf 'External clipboard into Find' | wl-copy
chord v
chord a
printf 'replacement clipboard owner' | wl-copy
chord c
incoming="$(timeout 8 wl-paste -n || true)"
printf 'Find contained <%s>\n' "$incoming"
[[ "$out_ok" = 1 && "$incoming" = 'External clipboard into Find' ]]
