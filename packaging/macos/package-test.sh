#!/usr/bin/env bash
# Exercise the release script with synthetic binaries and stand-in Apple tools on any POSIX host.
# A copy off the mounted image can fail verification even when the staged and mounted apps pass.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/pdfcraft package.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp/tools" "$tmp/target/aarch64-apple-darwin/release"
for bin in pdfcraft pdfcraft-cli; do
  printf '#!/bin/sh\nexit 0\n' > "$tmp/target/aarch64-apple-darwin/release/$bin"
  chmod +x "$tmp/target/aarch64-apple-darwin/release/$bin"
done
cp -R "$tmp/target/aarch64-apple-darwin" "$tmp/target/x86_64-apple-darwin"

cat > "$tmp/tools/stand-in" <<'STUB'
#!/usr/bin/env bash
set -eu
dest="${!#}"
case "${0##*/}" in
  lipo)
    if [[ "$1" == -create ]]; then cp "$4" "$3"; else echo "arm64 x86_64"; fi ;;
  uname) echo arm64 ;;
  cargo) touch "$dest/model.LICENCE.txt"; echo model > "$dest/ATTRIBUTION.txt" ;;
  xcrun) echo '{}' ;;
  plutil) if [[ "$1" == -extract ]]; then echo Accepted; fi ;;
  ditto)
    if [[ "$FAIL" == ditto && -f "$1/from-image" ]]; then echo ditto >> "$LOG"; exit 1; fi
    if [[ "$1" == -c ]]; then touch "$dest"; else cp -R "$1" "$dest"; fi ;;
  hdiutil)
    case "$1" in
      create) touch "$dest" ;;
      attach)
        while [[ "$1" != -mountpoint ]]; do shift; done
        cp -R "$CARGO_TARGET_DIR/macos-package/dmg/PdfCraft.app" "$2/"
        touch "$2/PdfCraft.app/from-image" ;;
      detach) echo detached >> "$LOG" ;;
    esac ;;
  codesign|spctl)
    if [[ -f "$dest/from-image" && "$dest" != */dmg-check/* ]]; then
      echo "${0##*/}" >> "$LOG"
      if [[ "${0##*/}" == "$FAIL" ]]; then exit 1; fi
    fi ;;
esac
STUB
chmod +x "$tmp/tools/stand-in"
for tool in lipo uname cargo xcrun plutil ditto hdiutil codesign spctl; do
  ln -s stand-in "$tmp/tools/$tool"
done

run() {
  : > "$tmp/log"
  env -i PATH="$tmp/tools:$PATH" CARGO_TARGET_DIR="$tmp/target" DIST="$tmp/dist" LOG="$tmp/log" FAIL="$1" \
    MACOS_SIGN_IDENTITY="${2:-fixture}" APPLE_ID=fixture APPLE_PASSWORD=fixture APPLE_TEAM_ID=fixture \
    bash "$here/package.sh" --skip-build --arch universal > "$tmp/output" 2>&1
}
run none || { cat "$tmp/output"; exit 1; }
# Ad-hoc builds still verify the signature, but Gatekeeper cannot accept them.
run spctl - || { cat "$tmp/output"; exit 1; }
grep -qx codesign "$tmp/log"
for failure in ditto codesign spctl; do
  if run "$failure"; then echo "accepted an installed copy rejected by $failure" >&2; exit 1; fi
  grep -qx detached "$tmp/log"
  grep -qx "$failure" "$tmp/log"
done
