#!/usr/bin/env bash
# Check the macOS release artifacts as the ArtCraft Launcher installs them:
#
#   $DIST/pdfcraft-<version>-macos-<arch>.dmg
#   $DIST/pdfcraft-cli-<version>-macos-<arch>.zip
#
# Usage: packaging/macos/verify.sh [--arch universal|aarch64|x86_64]
#
# The launcher copies PdfCraft.app out of the DMG and then runs:
#   codesign --verify --all-architectures --deep --strict
#   codesign --verify --check-notarization -R=notarized
#   spctl --assess
# `--check-notarization` looks the ticket up online and requires every architecture, so a
# stapled ticket is not enough: the live ticket must still list every slice CDHash.
#
# With a real signing identity and notarization credentials (the same names package.sh
# reads) every check is strict. Without them, only signature integrity is required.
# Nothing here reads or prints a secret's value.
set -euo pipefail
# shellcheck source=../env.sh
. "$(dirname "${BASH_SOURCE[0]}")/../env.sh"
HERE="$ROOT/packaging/macos"

ARCH=universal
while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch) ARCH="$2"; shift 2 ;;
    -h | --help) sed -n '2,18p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
case "$ARCH" in
  universal) WANT_ARCHS="arm64 x86_64" ;;
  aarch64) WANT_ARCHS="arm64" ;;
  x86_64) WANT_ARCHS="x86_64" ;;
  *) echo "unknown --arch $ARCH" >&2; exit 2 ;;
esac

DMG="$DIST/pdfcraft-$VERSION-macos-$ARCH.dmg"
CLI_ZIP="$DIST/pdfcraft-cli-$VERSION-macos-$ARCH.zip"
IDENTITY="${MACOS_SIGN_IDENTITY:--}"
STRICT=0
if [[ "$IDENTITY" != "-" ]] && [[ -n "${APPLE_ID:-}" ]] && [[ -n "${APPLE_PASSWORD:-}" ]] && [[ -n "${APPLE_TEAM_ID:-}" ]]; then
  STRICT=1
fi

FAILED=0
fail() {
  if [[ "$STRICT" = 1 ]]; then
    echo "error: $*" >&2
    FAILED=1
  else
    warn "$* (expected without signing secrets)"
  fi
}

stapler_retry() {
  local action="$1" target="$2" try
  for try in 1 2 3 4; do
    xcrun stapler "$action" "$target" && return 0
    [[ "$try" = 4 ]] && break
    echo "stapler $action failed (try $try of 4); retrying in $((try * 20)) s" >&2
    sleep $((try * 20))
  done
  return 1
}

assess() {
  local out attempt tries=1
  [[ "$STRICT" = 1 ]] && tries=5
  for attempt in $(seq "$tries"); do
    if out="$(spctl "$@" 2>&1)"; then
      printf '%s\n' "$out"
      return 0
    fi
    [[ "$attempt" = "$tries" ]] || sleep 10
  done
  printf '%s\n' "$out"
  return 1
}

want_archs="$(printf '%s\n' "$WANT_ARCHS" | tr ' ' '\n' | awk 'NF' | sort | paste -sd ' ' -)"

check_archs() {
  local bin="$1" have
  have="$(lipo -archs "$bin" | tr ' ' '\n' | awk 'NF' | sort | paste -sd ' ' -)"
  if [[ "$have" != "$want_archs" ]]; then
    echo "error: $(basename "$bin") architectures mismatch (want: $want_archs, has: $have)" >&2
    exit 1
  fi
}

# CDHashes of every slice of every Mach-O in the bundle.
collect_cdhashes() {
  local target="$1" bin arch details hash
  CDHASHES=()
  for bin in "$target/Contents/MacOS"/*; do
    [[ -f "$bin" && -x "$bin" ]] || continue
    check_archs "$bin"
    for arch in $WANT_ARCHS; do
      details="$(codesign -d --verbose=4 --arch "$arch" "$bin" 2>&1)"
      hash="$(awk -F= '/^CDHash=/{print $2; exit}' <<<"$details")"
      [[ -n "$hash" ]] || { echo "error: no CDHash for $(basename "$bin") $arch" >&2; exit 1; }
      CDHASHES+=("$hash")
    done
  done
  [[ "${#CDHASHES[@]}" -gt 0 ]] || { echo "error: no signed executables in $target" >&2; exit 1; }
}

# Fetch Apple's current ticket onto a copy, then require every collected CDHash.
check_live_ticket() {
  local app="$1" copy="$WORK/live-ticket.app"
  rm -rf "$copy"
  ditto "$app" "$copy"
  rm -f "$copy/Contents/CodeResources"
  stapler_retry staple "$copy" || { fail "could not fetch the live notarization ticket for $(basename "$app")"; return; }
  python3 "$HERE/ticket_hashes.py" "$copy/Contents/CodeResources" "${CDHASHES[@]}" \
    || fail "the live notarization ticket for $(basename "$app") does not cover every architecture"
}

check_launcher_notarization() {
  local target="$1"
  codesign --verify --check-notarization -R=notarized "$target" \
    || fail "$(basename "$target") failed the launcher notarization requirement"
}

for f in "$DMG" "$CLI_ZIP"; do
  if [[ ! -f "$f" ]]; then
    echo "error: missing $f" >&2
    exit 1
  fi
done

WORK="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/pdfcraft-verify.XXXXXX")"
MOUNTED_DMG=0
cleanup() {
  if [[ "$MOUNTED_DMG" = 1 ]]; then
    hdiutil detach "$WORK/dmg" >/dev/null 2>&1 || true
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

# ---- CLI zip -----------------------------------------------------------------------------------
echo "==> $(basename "$CLI_ZIP")"
ditto -x -k "$CLI_ZIP" "$WORK/cli"
CLI="$WORK/cli/pdfcraft-cli-$VERSION-macos-$ARCH/pdfcraft-cli"
if [[ ! -x "$CLI" ]]; then
  echo "error: $(basename "$CLI_ZIP") has no executable pdfcraft-cli-$VERSION-macos-$ARCH/pdfcraft-cli" >&2
  exit 1
fi
check_archs "$CLI"
codesign --verify --all-architectures --strict --verbose=2 "$CLI"
details="$(codesign -d --verbose=2 "$CLI" 2>&1)"
grep -E '^(Identifier|Format|CodeDirectory|Authority|Timestamp|TeamIdentifier)[= ]' <<<"$details" || true
grep -Eq '^CodeDirectory .*flags=0x[0-9a-f]+\([^)]*runtime' <<<"$details" \
  || fail "pdfcraft-cli is not signed with the hardened runtime"
grep -q '^Authority=Developer ID Application:' <<<"$details" \
  || fail "pdfcraft-cli is not signed with a Developer ID Application identity"
grep -q '^Timestamp=' <<<"$details" \
  || fail "pdfcraft-cli signature has no secure timestamp"
if [[ -n "${APPLE_TEAM_ID:-}" ]]; then
  grep -qx "TeamIdentifier=$APPLE_TEAM_ID" <<<"$details" \
    || fail "pdfcraft-cli is signed by a different team"
fi
if [[ "$STRICT" = 1 ]]; then
  check_launcher_notarization "$CLI"
  if gk="$(assess --assess --type install -vv "$CLI")"; then
    printf '%s\n' "$gk"
    grep -q 'source=Notarized Developer ID' <<<"$gk" \
      || fail "Gatekeeper accepts pdfcraft-cli but not as notarized"
  else
    printf '%s\n' "$gk"
    fail "Gatekeeper rejects pdfcraft-cli (not notarized?)"
  fi
fi

# ---- DMG ---------------------------------------------------------------------------------------
echo "==> $(basename "$DMG")"
codesign --verify --strict --verbose=2 "$DMG"
mkdir -p "$WORK/dmg"
hdiutil attach -nobrowse -readonly -noautoopen -mountpoint "$WORK/dmg" "$DMG" >/dev/null
MOUNTED_DMG=1
APP="$WORK/dmg/PdfCraft.app"
if [[ ! -d "$APP" ]]; then
  echo "error: $(basename "$DMG") has no PdfCraft.app" >&2
  exit 1
fi
codesign --verify --all-architectures --deep --strict --verbose=2 "$APP"
app_details="$(codesign -d --verbose=2 "$APP" 2>&1)"
grep -qx 'Identifier=ai.storyteller.pdfcraft' <<<"$app_details" \
  || fail "PdfCraft.app is not signed as ai.storyteller.pdfcraft"
if [[ "$STRICT" = 1 ]]; then
  dmg_details="$(codesign -d --verbose=2 "$DMG" 2>&1)"
  grep -qx "TeamIdentifier=$APPLE_TEAM_ID" <<<"$dmg_details" \
    || fail "the DMG is not signed by team $APPLE_TEAM_ID"
  grep -q '^Authority=Developer ID Application:' <<<"$app_details" \
    || fail "PdfCraft.app is not signed with a Developer ID Application identity"
  grep -qx "TeamIdentifier=$APPLE_TEAM_ID" <<<"$app_details" \
    || fail "PdfCraft.app is signed by a different team"
  stapler_retry validate "$DMG" || fail "no notarization ticket stapled to the DMG"
  stapler_retry validate "$APP" || fail "no notarization ticket stapled to PdfCraft.app"
  collect_cdhashes "$APP"
  check_live_ticket "$APP"
  check_launcher_notarization "$APP"
  if gk="$(assess --assess --type execute -vv "$APP")"; then
    printf '%s\n' "$gk"
    grep -q 'source=Notarized Developer ID' <<<"$gk" \
      || fail "Gatekeeper accepts PdfCraft.app but not as notarized"
  else
    printf '%s\n' "$gk"
    fail "Gatekeeper rejects PdfCraft.app"
  fi
  assess --assess --type open --context context:primary-signature -vv "$DMG" \
    || fail "Gatekeeper rejects the DMG"
fi
hdiutil detach "$WORK/dmg" >/dev/null
MOUNTED_DMG=0

if [[ "$FAILED" != 0 ]]; then
  echo "error: macOS artifacts failed verification" >&2
  exit 1
fi

if [[ "$STRICT" = 1 ]]; then
  result="signed (Developer ID, hardened runtime), notarized; live ticket covers every slice"
else
  result="signature intact; Developer ID and notarization not required (no signing secrets)"
fi
echo "==> verified: $result"
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
  {
    echo "- macOS \`$(basename "$DMG")\`, \`$(basename "$CLI_ZIP")\`: $result"
  } >>"$GITHUB_STEP_SUMMARY"
fi
