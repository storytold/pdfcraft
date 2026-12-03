"""Build matched v3 legacy spool fixtures in the checkout used only by the runner."""
from pathlib import Path
import subprocess

base = "a39d457b05eed51316ae3185d2a90bfe84b2abde"
candidate = "c255776213f6466eda228e89825961415bc1f23b"
previous = "6afe03f5b6de3c288ddcd3dbf0bb0320a2b20ca8"
manifest_paths = subprocess.check_output(
    ["git", "grep", "-l", previous, "--", "*.toml"], encoding="utf-8"
).splitlines()
assert "Cargo.toml" in manifest_paths
for manifest in map(Path, manifest_paths):
    manifest.write_text(manifest.read_text(encoding="utf-8").replace(previous, candidate), encoding="utf-8", newline="\n")

engine = Path("crates/engine/Cargo.toml")
source = engine.read_text(encoding="utf-8")
assert source.count("[dev-dependencies]\n") == 1
engine.write_text(source.replace("[dev-dependencies]\n", "[dev-dependencies]\ncraft-print = { workspace = true }\n"), encoding="utf-8", newline="\n")

spooler = Path("crates/engine/src/spooler.rs")
original = subprocess.check_output(["git", "show", f"{base}:{spooler.as_posix()}"], encoding="utf-8")
body = original[original.index("struct Flattened {"):original.index("#[cfg(test)]\nmod tests")]
body = body.replace("fn flattened_for_job", "pub(super) fn flattened_for_job")
body = body.replace("struct Flattened", "pub(super) struct Flattened")
body = body.replace("    pdf: Vec<u8>", "    pub(super) pdf: Vec<u8>", 1)
body = body.replace("    every_sheet: bool", "    pub(super) every_sheet: bool", 1)
# Both versions use the same contributor selector. Compare the placement and replacement layer.
body = body.replace("page_uses_transparency", "page_draws_transparency")
fixture = Path(".github/qa/flatten-docs-tests.rs").read_text(encoding="utf-8")
source = spooler.read_text(encoding="utf-8").rstrip()
assert source.endswith("}")
baseline = '''
    mod baseline {
        use super::*;
        use craft_pdf::spool_raster::MAX_FLATTENED_BYTES;
'''
spooler.write_text(source[:-1] + baseline + body + "    }\n" + fixture + "}\n", encoding="utf-8", newline="\n")
