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
curl -sSfL https://github.com/user-attachments/files/35619731/pdfcraft-sharpness-test.pdf -o "$CLIP_DIR/sharpness.pdf"
echo "7f0549a3fbae548e35d71b63a1f9c85bcb1c52d65aab605b2bb80110351f4081  $CLIP_DIR/sharpness.pdf" | sha256sum -c
flatpak run --filesystem="$CLIP_DIR:ro" --env=PDFCRAFT_CONTROL_TOKEN="$PDFCRAFT_CONTROL_TOKEN" --env=PDFCRAFT_RENDERER=gl ai.storyteller.pdfcraft --new-window --control 48572 "$CLIP_DIR/sharpness.pdf" >/tmp/pdfcraft-sharpness.out 2>&1 &
python3 - <<'PY'
import json,os,socket,subprocess,time
for _ in range(120):
 try:
  s=socket.create_connection(('127.0.0.1',48572),timeout=.5);break
 except OSError:time.sleep(.5)
else:raise RuntimeError('PdfCraft sharpness window never became ready')
with s,s.makefile('rwb') as f:
 s.settimeout(15)
 def call(method,params):
  f.write((json.dumps({'id':1,'method':method,'params':params})+'\n').encode());f.flush()
  reply=json.loads(f.readline());assert reply['ok'],reply
  return reply['result']
 call('auth',{'token':os.environ['PDFCRAFT_CONTROL_TOKEN']})
 for zoom in ['100','125','100']:
  call('ui.set',{'key':'zoom','value':zoom})
  time.sleep(.4)
  state=call('ui.state',{})['active']
  rect=state['pages_on_screen'][0]['rect']
  print(f"Reporter PDF at {zoom}%, origin={rect[:2]}, screen width={rect[2]-rect[0]}",flush=True)
  subprocess.run(['grim',f'/tmp/sharpness-{zoom}.png'],check=True)
  assert state['zoom_percent']==int(zoom) and all(abs(v-round(v))<.001 for v in rect[:2]),state
 subprocess.run(['grim','/tmp/sharpness-100.png'],check=True)
 call('ui.quit',{})
PY
sleep 1
flatpak run --filesystem="$CLIP_DIR:ro" --env=PDFCRAFT_CONTROL_TOKEN="$PDFCRAFT_CONTROL_TOKEN" --env=PDFCRAFT_RENDERER=gl ai.storyteller.pdfcraft --new-window --control 48573 "$CLIP_DIR/clipboard-source.pdf" >/tmp/pdfcraft.out 2>&1 &
for i in $(seq 80); do
  swaymsg -t get_tree | jq -e '..|objects|select(.focused == true and (.app_id // ""|ascii_downcase|contains("pdfcraft")))' >/dev/null && break
  sleep 1
done
swaymsg -t get_tree | jq '..|objects|select(.app_id != null)|{name,app_id,focused}'
sleep 3
swaymsg -t get_tree | jq -e '..|objects|select(.focused == true and (.name // ""|contains("clipboard-source.pdf")))'
curl -sSfL https://raw.githubusercontent.com/atx/wtype/4b9cc29664f178cf380ccfe7f98405d38dffda3c/protocol/virtual-keyboard-unstable-v1.xml -o /tmp/virtual-keyboard.xml
wayland-scanner client-header /tmp/virtual-keyboard.xml /tmp/virtual-keyboard.h
wayland-scanner private-code /tmp/virtual-keyboard.xml /tmp/virtual-keyboard.c
curl -sSfL https://raw.githubusercontent.com/swaywm/wlr-protocols/b010a03648b88d143236de193bddbfea0c08bc84/unstable/wlr-virtual-pointer-unstable-v1.xml -o /tmp/virtual-pointer.xml
wayland-scanner client-header /tmp/virtual-pointer.xml /tmp/virtual-pointer.h
wayland-scanner private-code /tmp/virtual-pointer.xml /tmp/virtual-pointer.c
cc -D_GNU_SOURCE -I/tmp .github/qa/clipboard-key.c /tmp/virtual-keyboard.c /tmp/virtual-pointer.c -lwayland-client -lxkbcommon -o /tmp/clipboard-key
coproc KEYBOARD { /tmp/clipboard-key keyboard; }
chord() { local ack; printf '%s\n' "$1" >&"${KEYBOARD[1]}"; read -r ack <&"${KEYBOARD[0]}"; [[ "$ack" = done ]]; sleep .6; }
/tmp/clipboard-key 700 420 1
sleep .5
printf 'preexisting external contents' | wl-copy
# 0.22 offers the currently public 0.23 update in a blocking dialog.
/tmp/clipboard-key 655 510 1
sleep .8
grim /tmp/document-scene.png
tesseract /tmp/document-scene.png stdout --psm 11 tsv 2>/dev/null > /tmp/ocr.tsv
awk -F '\t' '$12 != "" {print $7,$8,$12}' /tmp/ocr.tsv | tail -80
read -r tx ty < <(awk -F '\t' '$12 == "seat" {print int($7+$9/2),int($8+$10/2);exit}' /tmp/ocr.tsv)
/tmp/clipboard-key "$tx" "$ty" 2
sleep .5
chord c
out="$(timeout 8 wl-paste -n || true)"
printf 'Document copy yielded <%s>\n' "$out"
out_ok=0
[[ "$out" == *'seat'* ]] && out_ok=1
cat > /tmp/find-state.py <<'PY'
import json,os,socket,sys
with socket.create_connection(('127.0.0.1',48573),timeout=5) as sock,sock.makefile('rwb') as f:
 def call(method,params):
  f.write((json.dumps(dict(id=1,method=method,params=params))+'\n').encode());f.flush()
  r=json.loads(f.readline());assert r['ok'],r;return r['result']
 call('auth',{'token':os.environ['PDFCRAFT_CONTROL_TOKEN']})
 active=call('ui.state',{})['active']
 print(sys.argv[1], 'find_open',active.get('find_open'))
 nodes=call('ui.inspect',{'limit':2000})['widgets']
 for n in nodes:
  role=str(n.get('role','')).lower()
  if any(r in role for r in ['text_input','textbox','text_edit','textinput','textedit','search','entry']) or n.get('focused') or 'Find' in str(n.get('label','')):
   print(str(n)[:700])
  if sys.argv[1] in ('after-paste','before-refocus') and n.get('label')=='Find text' and n.get('role')=='TextInput':
   assert n['value']=='External clipboard into Find',n
   r=n['rect'];open('/tmp/field.xy','w').write(f'{int(r[0]+30)} {int((r[1]+r[3])/2)}\n')
PY
chord f
python3 /tmp/find-state.py after-open
grim /tmp/find-open.png
printf 'External clipboard into Find' | wl-copy
chord v
python3 /tmp/find-state.py after-paste
grim /tmp/find-pasted.png
printf 'replacement clipboard owner' | wl-copy
# An external owner can open its own Wayland surface. Return focus to the
# actual text field, as a user returning from another application does.
python3 /tmp/find-state.py before-refocus
read -r fx fy < /tmp/field.xy
read -r ox oy < <(swaymsg -t get_tree | jq -r '..|objects|select(.focused==true and (.app_id // ""|ascii_downcase|contains("pdfcraft")))|[(.rect.x+.window_rect.x),(.rect.y+.window_rect.y)]|@tsv')
/tmp/clipboard-key "$((fx+ox))" "$((fy+oy))" 1
sleep .4
chord a
chord c
incoming="$(timeout 8 wl-paste -n || true)"
printf 'Find contained <%s>\n' "$incoming"
python3 /tmp/find-state.py after-copy
chord a
wtype -s 100 'typed replacement'
sleep .6
python3 /tmp/find-state.py typed-replacement
[[ "$out_ok" = 1 && "$incoming" = 'External clipboard into Find' ]]
