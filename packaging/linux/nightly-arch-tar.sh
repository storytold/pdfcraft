#!/usr/bin/env bash
# Stage the PdfCraft Nightly-only handoff for the Arch packager.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
source_tree="$1"
work="$2"
destination="$3"
basename="$4"
stage="$work/$basename"

mkdir -p "$work"
cp -R "$source_tree" "$stage"
mkdir "$stage/bin/.pdfcraft-nightly"
mv "$stage/bin/pdfcraft" "$stage/bin/.pdfcraft-nightly/pdfcraft"
cp "$here/nightly-arch-launch.sh" "$stage/bin/pdfcraft"
chmod 755 "$stage/bin/pdfcraft"
# The file managers' "Combine files in PdfCraft" entries (#585) sit at paths the stable package
# owns and run the stable `pdfcraft` command: leave them out of Nightly, as the deb/rpm do.
rm -rf "$stage/share/kio/servicemenus" "$stage/share/nemo/actions" \
  "$stage/share/file-manager/actions" "$stage/share/pdfcraft/nautilus-scripts"
rmdir -p --ignore-fail-on-non-empty "$stage/share/kio" "$stage/share/nemo" "$stage/share/file-manager" 2>/dev/null || true
# Keep OCR models under share/pdfcraft-nightly so the Arch nightly package can install
# side-by-side with stable ai.storyteller.pdfcraft without file conflicts on /usr/share/pdfcraft.
if [[ -d "$stage/share/pdfcraft" ]]; then
  mv "$stage/share/pdfcraft" "$stage/share/pdfcraft-nightly"
fi
tar -C "$work" -czf "$destination/$basename.tar.gz" "$basename"
echo "wrote $destination/$basename.tar.gz"
