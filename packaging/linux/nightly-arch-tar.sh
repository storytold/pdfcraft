#!/usr/bin/env bash
# Stage the rpdf Nightly-only handoff for the Arch packager.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
source_tree="$1"
work="$2"
destination="$3"
basename="$4"
stage="$work/$basename"

mkdir -p "$work"
cp -R "$source_tree" "$stage"
mkdir "$stage/bin/.rpdf-nightly"
mv "$stage/bin/rpdf" "$stage/bin/.rpdf-nightly/rpdf"
cp "$here/nightly-arch-launch.sh" "$stage/bin/rpdf"
chmod 755 "$stage/bin/rpdf"
# Keep OCR models under share/rpdf-nightly so the Arch nightly package can install
# side-by-side with stable ai.storyteller.rpdf without file conflicts on /usr/share/rpdf.
if [[ -d "$stage/share/rpdf" ]]; then
  mv "$stage/share/rpdf" "$stage/share/rpdf-nightly"
fi
tar -C "$work" -czf "$destination/$basename.tar.gz" "$basename"
echo "wrote $destination/$basename.tar.gz"
