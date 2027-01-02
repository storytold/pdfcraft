# PC-012 Offline Office Engine Prototypes

These proof-of-concept prototypes live strictly outside `src/` and are **not** integrated into the production application or `package.json`. They validate the architectural mechanics (safe OPC/ZIP container parsing, OOXML round-trip editing, safe formula evaluation without `eval()`, macro/XXE/bomb blocking, and offline PDF preview export) recommended in:

- `docs/audit/OFFICE_ENGINE_EVALUATION.md`
- `docs/architecture/OFFICE_ENGINE_DECISION.md`

## Files

| File | Purpose |
| :--- | :--- |
| `ooxmlZip.ts` | Bounded OPC/ZIP reader & writer (`node:zlib`), CRC-32 check, path-traversal guard, ZIP-bomb guard, DTD/XXE rejection, macro detection & stripping, external-relationship detection. |
| `docxPrototype.ts` | Minimal DOCX AST parser, editor, safe round-trip saver, plain-text extractor, and paginated PDF preview export (`pdf-lib`). |
| `xlsxPrototype.ts` | Minimal XLSX workbook parser, safe formula evaluator (`SUM`, `AVERAGE`, `MIN`, `MAX`, `COUNT`, `IF`, arithmetic, cycle & `/0` detection), cell editor, safe round-trip saver, and landscape PDF grid export. |
| `pptxPrototype.ts` | Minimal PPTX deck parser, slide editor, slide reorder, speaker-note preservation, safe round-trip saver, and 16:9 PDF export. |
| `benchmark.ts` | Reproducible Small / Medium / Large benchmark harness (`--json` supported). |

## Run in This Workspace (Runnable)

```bash
# Run prototype & security unit tests
bun test tests/officeEnginePrototypes.test.ts

# Run reproducible Markdown benchmark table
bun run prototypes/office-engines/benchmark.ts

# Run structured JSON benchmark output
bun run prototypes/office-engines/benchmark.ts --json
```

## Native Rust / Android Validation (NOT RUNNABLE in This Container)

This sandbox does not include `rustc`, `cargo`, `java`, `gradle`, the Android NDK, or upstream `crates/*`. Before any production integration (PC-014), run native benchmarks and APK-size checks on a Linux/macOS CI host with the Rust & Android toolchain:

```bash
# Example crate evaluation workspace (outside production Cargo.toml until license sign-off)
# Add: zip = "9.10", quick-xml = "0.43", calamine = "0.36", ironcalc = "0.9",
#      umya-spreadsheet = "3.1", rust_xlsxwriter = "0.107", docx-rs = "0.4",
#      ppt-rs = "0.2", typst = "0.15"
cargo check --target aarch64-linux-android
cargo check --target armv7-linux-androideabi
cargo check --target x86_64-linux-android
cargo deny check licenses advisories bans
cargo bench
```

Measure per-ABI `.so` size delta (`llvm-size` / `du -h`) and peak PSS memory on an Android 12+ physical device (or emulator) with real DOCX/XLSX/PPTX interoperability fixtures (Word, Excel, PowerPoint, LibreOffice Calc/Writer/Impress).
