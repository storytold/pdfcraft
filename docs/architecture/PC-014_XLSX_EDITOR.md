# PC-014: Native Offline XLSX Spreadsheet Editor

**Date:** 2027-01-01  
**Status:** Verified on Web (`bun test`, `tsc --noEmit`, `vite build`, headless Chromium). Android Kotlin/Gradle & Rust `crates/office` targets are `NOT RUNNABLE` in this container.  
**New npm Dependencies:** **0** (reuses hardened `src/docx/opcZip.ts` + `pdf-lib`).

## Architecture Overview

| Module | Responsibility |
| :--- | :--- |
| `src/xlsx/xlsxModel.ts` | Sparse `Map<string, XlsxCell>` keyed by `"R,C"` (0-based), styles, number formats (incl. Excel 1900 serial dates), merges, freeze panes, tables, auto-filters, sorting, row/col/sheet CRUD, find & replace, RFC 4180 CSV import/export, bounded undo/redo, and 4 starter templates (`blank`, `budget`, `sales`, `inventory`). |
| `src/xlsx/formulaEngine.ts` | Zero-`eval` recursive-descent Excel formula parser & dependency-ordered memoized DFS evaluator (`recalculateWorkbook`). Supports arithmetic, comparisons, `&` concatenation, `$A$1` references, ranges, cross-sheet refs (`'Monthly Budget'!B7*12`), lazy `IF`/`IFERROR`, cycle detection (`#CYCLE!`), division-by-zero (`#DIV/0!`), and unsupported function reporting (`#UNSUPPORTED!`). Never mutates or flattens `cell.formula`. |
| `src/xlsx/xlsxCodec.ts` | Hardened OOXML XLSX reader/writer/fidelity scorer reusing `src/docx/opcZip.ts`. Preserves `<f>` formulas verbatim alongside cached `<v>` results, round-trips `sharedStrings.xml`, `styles.xml` (`numFmts`, `fonts`, `fills`, `borders`, `cellXfs`), `worksheets/sheetN.xml` (sparse `<c>`, `mergeCells`, frozen `pane`, `cols`, row heights, `autoFilter`), `tables/tableN.xml`, `charts/chartN.xml` + drawings, and `docProps/core.xml`. Preserves untouched auxiliary OOXML parts byte-for-byte in `preservedParts`. |
| `src/xlsx/xlsxPdfExport.ts` | Landscape US Letter `pdf-lib` exporter (`exportXlsxToPdf`) + `extractChartSeriesData` helper. Renders styled grids, merged spans, headers/footers, and vector `column`, `bar`, `line`, and `pie` charts with WinAnsi sanitization. |
| `src/xlsx/xlsxRecovery.ts` | Sparse `Map` → compact tuple-array autosave recovery (`localStorage`, 7-day TTL, skips >15k cells / >1.5M chars) and version checkpoints (cap 8). Isolated from source workbook bytes. |
| `src/components/XlsxChartPanel.tsx` | Pure-SVG interactive chart renderer (`column`, `bar`, `line`, `pie`), chart creator from selected cell range, and chart deletion controls. |
| `src/components/XlsxEditorWorkspace.tsx` | `CreateXlsxModal` (4 templates) + `XlsxEditorWorkspace`: row-virtualized grid (`OVERSCAN_ROWS = 8`), sticky frozen rows/cols, merged cell spans, synchronized `fx` formula bar, multi-sheet tab bar, compact formatting & data ribbon, auto-filter popover, compatibility warnings banner, autosave recovery banner, find & replace, Charts & Version History drawers, copy-first Save dialog (`Overwrite original` requires explicit checkbox), and capture-phase keyboard navigation. |
| `apps/pdfcraft-android/android/feature/xlsx/` | Pure Kotlin policy mirror (`XlsxEditorPolicy.kt`, `XlsxEditorPolicyTest.kt`) for future Compose + UniFFI `crates/office` integration (`NOT RUNNABLE` here). |

## Supported Excel Functions (41)

`SUM`, `AVERAGE`, `AVG`, `MIN`, `MAX`, `COUNT`, `COUNTA`, `COUNTIF`, `SUMIF`, `IF`, `AND`, `OR`, `NOT`, `IFERROR`, `ISBLANK`, `ISNUMBER`, `ISTEXT`, `ABS`, `ROUND`, `ROUNDUP`, `ROUNDDOWN`, `INT`, `MOD`, `SQRT`, `POWER`, `FLOOR`, `CEIL`, `LEN`, `LOWER`, `UPPER`, `TRIM`, `LEFT`, `RIGHT`, `MID`, `CONCAT`, `CONCATENATE`, `TRUE`, `FALSE`, `PI`, `VLOOKUP`, `INDEX`, `MATCH`.

Unsupported functions (e.g., `XLOOKUP`, `FILTER`, `LAMBDA`, `LET`, `XMatch`) are **never** replaced with cached values: their `<f>` formula XML is written verbatim on save, `cell.error` reports `#UNSUPPORTED!`, and an `UNSUPPORTED_FUNCTION` compatibility warning is surfaced.

## Unsupported Features & Compatibility Warnings

The following Excel features trigger explicit `XlsxCompatibilityWarning` banners while untouched auxiliary XML parts remain preserved byte-for-byte on save:
- `PIVOT_TABLE` (`xl/pivotTables/*`)
- `SLICER` (`xl/slicers/*`)
- `SPARKLINE`
- `CONDITIONAL_FORMATTING`
- `DATA_VALIDATION`
- `COMMENT_NOTES`
- `ARRAY_FORMULA`
- `EXTERNAL_LINK`
- `CHART_SIMPLIFIED` (advanced chart series/axes beyond column/bar/line/pie)
- `UNSUPPORTED_FUNCTION`
- `MACRO_STRIPPED` (`xl/vbaProject.bin` — never executed, stripped on safe re-save)

**PPTX remains honestly Tier-0 (`none`)** until a native PPTX engine is implemented.

## Security Invariants

1. **Zero `eval` / `Function`:** Formulas run solely through the hand-written recursive-descent parser and allowlisted function table.
2. **Hardened OOXML container handling (`src/docx/opcZip.ts`):** Enforces CRC-32 checks, path-traversal rejection, entry count/size/compression-ratio ZIP-bomb guards, DTD/XXE rejection, and OLE2 encrypted-file rejection (`ENCRYPTED_OOXML`).
3. **Macro safety:** VBA macro payloads (`xl/vbaProject.bin`, `vbaData.xml`, `/macros/`) are never executed and are stripped on re-save.
4. **Copy-first persistence:** Save dialog defaults to `Save a copy`; overwriting the original workbook requires explicit confirmation checkbox. Autosave recovery uses an isolated journal and never mutates source bytes.

## Measured Round-Trip Fidelity (`bun test tests/xlsxEditor.test.ts`)

| Template | Overall | Values | Formulas | Structure | Formatting | Charts | Zip Bytes |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `blank` | 100.0% | 100.0% | 100.0% | 100.0% | 100.0% | 100.0% | 2,671 |
| `budget` | 100.0% | 100.0% | 100.0% | 100.0% | 100.0% | 100.0% | 5,786 |
| `sales` | 100.0% | 100.0% | 100.0% | 100.0% | 100.0% | 100.0% | 5,458 |
| `inventory` | 100.0% | 100.0% | 100.0% | 100.0% | 100.0% | 100.0% | 3,518 |

## Measured Large-Workbook Benchmark (10,000 rows × 6 cols = 60,001 sparse cells incl. `SUM(C1:C10000)`)

| Step | Measured Time (Bun 1.4.5, Linux container) |
| :--- | ---: |
| Build sparse model | 34.1 ms |
| Recalculate (`SUM(C1:C10000)`) | 36.0 ms |
| Serialize `.xlsx` (278,860 bytes ZIP) | 136.9 ms |
| Parse & recalculate `.xlsx` | 347.9 ms |
| **Total end-to-end** | **555.5 ms** |

## Limitations / Not Runnable Here

- **Android/Kotlin & Rust CI:** `XlsxEditorPolicy.kt` and `XlsxEditorPolicyTest.kt` could not be compiled or executed (`java`/`gradle`/`cargo`/`rustc` absent in container).
- **Cross-vendor interoperability:** Real-world round-trip validation against Microsoft Excel and LibreOffice Calc has not yet been executed in this container.
