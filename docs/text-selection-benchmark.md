# Text selection benchmark

The render example exercises page text from the same `RequestKind::Text` entry point as the canvas. Its same-page pointer adapter calls the engine APIs used by the Select tool. It records native glyph quads and the corresponding clipboard text. The run is headless and does not measure canvas painting, complete UI frame latency, rendering during scrolling, or OS clipboard latency.

## Reproduce

From the repository root, run the following with a release build on each revision. Use the same compiler, build profile, fonts, machine, and fixture bytes across revisions. Point `fixture-dir` to an external directory.

```sh
cargo run --release -p pdfcraft-render --example selection_bench -- synthetic
cargo run --release -p pdfcraft-render --example selection_bench -- synthetic-lines 11
cargo run --release -p pdfcraft-render --example selection_bench -- regressions <fixture-dir>
cargo run --release -p pdfcraft-render --example selection_bench -- inspect <file.pdf> <page>
cargo run --release -p pdfcraft-render --example selection_bench -- trace <file.pdf> <page> 195 307 195 339 195 415 195 437
cargo run --release -p pdfcraft-render --features layout-model --example selection_bench -- hybrid <fixture-dir> <inference.onnx>
```

`synthetic-lines SEED` prints one seed's generated layers line by line, and each trace's extra and missing glyphs. Set `SELECTION_BENCH_POLICY=rows` or `SELECTION_BENCH_POLICY=flow` to measure a drag-policy ablation on the same layout. `rows` takes the nearest glyph and visual rows everywhere, as main and PR #9325 do. `flow` holds every drag to its flow and takes rows only in table regions, as the first redesign did.

Coordinates are top-left display-page points at native scale and default viewer rotation. Pages are one-based. The first point is the initial press, with subsequent points supplied in gesture order. `inspect` prints line index, logical glyph range, native-coordinate bounds and text for planning manual cases. `trace` prints selected glyph quadrilaterals and escaped clipboard text for each supplied move. These commands print document text to stdout, so keep the resulting traces local when using third-party documents.

The checked-in harness adapter matches the engine alongside it. To compare older revisions, copy `crates/render/examples/selection_bench.rs` and `crates/render/examples/selection_bench/` into a detached worktree of the baseline (`git worktree add --detach <dir> <rev>`). None of the three baselines has the layout graph or the layout model, so the copy needs these changes beside the adapter's before it builds:

- `selection_bench.rs`: drop the `RegionKind` and `vision::LayoutProvider` imports, the `hybrid` arm of `main`, the `provider` parameter of `regressions` with the block that detects and prints regions (`detect_layout`, `layout_graph`, `layout_graph_with_vision`), and build each page's adapter with `adapter::Selection::new(&layer)` in place of `with_evidence`.
- `selection_bench/adapter.rs`: drop the `SelectionLayout`, `selection::Selected` and `VisionRegion` imports, `with_evidence` and the policies, and keep `Selected` as the glyphs and text of a range or of rows, from the baseline's `PageText` calls described next.

`selection_bench/synthetic.rs` needs no change: it uses only `text::layout`, `PageText`, `TextGlyph` and the adapter.

On main `dc3ad35f` and PR #9325 `272f664a`, use `PageText::nearest` for both press and move, then query `visual_between` with the pointer x. On PR #7745 `46880118`, use `nearest` for press and `nearest_from` for moves. Pass the head center x into `visual_between` when `beside_column(head, x, head_y)` is true or when `nearest(x, head_y)` is outside the head's line. Otherwise use the pointer x. For those three baselines, `visual_between` returning no row selection means an inclusive anchor–head reading-order range. Each tracks the respective `crates/ui-egui/src/canvas/selection.rs` implementation, limited to a single page with default viewer rotation.

## Fixture provenance

Store the attachments outside the checkout under the filenames below. Verify the SHA-256 after downloading. The tested attachments are user-submitted originals and have no redistribution grant on which this suite relies.

| External filename | SHA-256 | One-based pages |
|---|---|---|
| [PDFBOX-1049-48022.pdf](https://issues.apache.org/jira/secure/attachment/12483726/48022.pdf) | `9d5f11f7fc6e3c39e2a40877a2caff6626a59d6718353b6136cdf1a1910caebf` | 3 |
| [PDFBOX-1118-SDT1138-021.pdf](https://issues.apache.org/jira/secure/attachment/12494573/SDT1138-021.pdf) | `b61c6fc82c392f7242fedbb751b41b797e073ebec34c73c3a202c041d9a50c35` | 1 |
| [PDFBOX-2000-wrongpdf.pdf](https://issues.apache.org/jira/secure/attachment/12636706/wrongpdf.pdf) | `3a84578d2ed6419b2763d7a668bc90d5bcecdd69c25291a1df7ce9dfb303d266` | 1–3 |
| [PDFBOX-2043-Sample.pdf](https://issues.apache.org/jira/secure/attachment/12642111/Sample.pdf) | `09f9d04fd9458b0eb304e6989db6caa10ddbb0ef4d4e3143af3d9737d44985ea` | 1 |
| [PDFBOX-398-7.pdf](https://issues.apache.org/jira/secure/attachment/12397138/7.pdf) | `deab0f130b29223ff7ca90c7e1251505c96102203b9ae8f18f69cc705af9b64d` | 1 |
| [PDFBOX-980-prot_dna_long.pdf](https://issues.apache.org/jira/secure/attachment/12473701/prot_dna_long.pdf) | `779a865a3347fd46e5b410657d2c7ac170110a3cf065b639af01ddef424dfb8c` | 3 |

Two reading-order probes use public reviewer annotations on the commission table and table of contents. The commission check tests the logical line identity of the name cell and printed row ID. The contents check tests adjacency of the two lines of one entry. Four pointer probes use independently specified physical regions on the PDFBox files: the magazine's first lower column, the newspaper's rightmost upper column, the paper's first column, and one table row across cells. For each of 24 moves, every selected glyph center must be in the annotated region. The final set must contain more than five glyphs and reach the endpoint. These are geometric integrity checks and do not assign per-glyph recall scores. [Reviewer report](https://github.com/storytold/pdfcraft/pull/9325#pullrequestreview-6202791263)

The issue #2387 PDF returned HTTP 403 at its publisher link during acquisition. This suite does not count it as reproduced. The original credit-column test PDF and the exact 1,022-page reviewer corpus and analysis script were not published in the inspected review threads. These results cover the six public attachments listed above. [Issue #2387](https://github.com/storytold/pdfcraft/issues/2387) · [Credit-column report](https://github.com/storytold/pdfcraft/pull/9325#issuecomment-7418805008)

## Read the results

- `page` records document and page, glyph and line counts, reading-text FNV-1a, a sorted native glyph/quad multiset FNV-1a, elapsed extraction time in ms, and truncation. Compare both hashes to distinguish ordering changes from representation changes. Finite-width diagnostic hashes are not proof of identity.
- `pointer` records an unscored 192-move sample per nonempty page and p95 endpoint selection time in ms. The timer starts after anchor setup and stops before text assembly and painting. Page extraction time includes reading-order construction.
- `check` rows are the annotated pass/fail probes. Use their booleans independently of the unscored page and timing rows.
- `synthetic` splits a fixed list of pseudorandom seeds into development and held-out sets. Each seed varies font size, spaces between columns, spacing between lines, ragged edges and input glyph permutation. The annotation is emitted by the typesetting recipe and does not consult the engine. A synthetic identity is Unicode string plus exact box coordinates. Compare successor pairs of distinct run labels. Selection F1 is the mean of per-trace final glyph-set F1. Contamination counts traces with a glyph outside the annotation at any sampled point. `glyphs-lost` and `glyphs-added` compare the full page against the generated source. `layout-p95-ms` times laying out each generated layer and `index-p95-ms` the selection index built over it, for both generators; both are separate from drag timings.

The synthetic cases cover straight left-column selection into whitespace, reversal, intentional crossing and structured three-cell rows. Seeds vary parameters within those two layout families. Results do not establish accuracy on unseen document families, real multilingual PDFs, or independently annotated corpora such as OmniDocBench and DocLayNet.

## Manual differential with Adobe Acrobat

Use the same PDF (verify SHA-256), 1-based page, zoom, viewer rotation, OS display scaling and page-content crop in each viewer. In both viewers set selection mode to text. Convert each native page point to screen coordinates by scaling and translating relative to the displayed page corners. Place the press and move through the points in order, at the same speed. Repeat in both directions. Keep native page points as the record, as window placement and chrome can move screen coordinates.

While the selection remains visible, capture a screenshot with both page corners or visible calibration marks. Copy to plain text and record the Unicode code points and whitespace without rewrapping. Run `trace` on PdfCraft to save its native geometry and text. A reviewer can assign glyph IDs from the reference page and compare inclusion, order and matched quads against both viewers. Record ambiguous endpoints before scoring. Change zoom and compare stability separately. Exclude machine clipboard integration and antialiasing differences from the glyph-set score.

A results record should include PDF SHA-256, page, application versions, screen scaling and zoom, press and move coordinates, copied text, highlighted glyph annotations, excluded ambiguous glyphs, and reviewer identity. Use the same geometry annotation for both viewers. No Acrobat measurement was made in the development session.

## Results

Release builds on Windows x86_64-pc-windows-gnu (rustc 1.100.1), AMD Ryzen 7 PRO 4750G, the six attachments above, the same font configuration (no craft-fonts bundle) for every arm. A, B and C ran the copied harness with the adapters described under Reproduce. D is this branch. E is D plus PP-DocLayoutV4 evidence through `layout_graph_with_vision`. No Acrobat measurement exists (F).

### Mandatory fixtures

| Check | A main | B #9325 | C #7745 | D redesign | E hybrid | F Acrobat |
|---|---|---|---|---|---|---|
| PDFBOX-1049 p3 · TOC entry lines consecutive | Pass | Fail | Pass | Pass | Pass | Not measured |
| PDFBOX-1118 p1 · magazine first-column drag | Fail | Pass | Pass | Pass | Pass | Not measured |
| PDFBOX-2000 p1 · article first-column drag | Fail | Fail | Pass | Pass | Pass | Not measured |
| PDFBOX-2043 p1 · commission row keeps name cell | Pass | Fail | Pass | Pass | Pass | Not measured |
| PDFBOX-398 p1 · newspaper outer-column drag | Fail | Pass | Pass | Pass | Pass | Not measured |
| PDFBOX-980 p3 · one table row across cells | Pass | Pass | Pass | Pass | Pass | Not measured |
| **Total** | 3/6 | 3/6 | 6/6 | **6/6** | 6/6 | Not measured |
| Largest pointer p95 (ms), 192 moves a page | 0.359 | 0.479 | 1.351 | 0.082 | 0.145 | |

E's evidence adds region kinds the native graph does not find on every page, and changes no check. Headers, headings and titles appear on PDFBOX-1049, 2000 and 398, footers on 1118 and 2043, captions on 2000 and 980, and a table on 2043. The table on 980 is found by both. Model load, inference times and the per-page kinds are in [text-selection-model.md](text-selection-model.md). The mandatory fixtures show no measured gain from the model: D already passes them all.

D's native glyph/quad multiset hashes match A, B and C on all eight pages: no glyph is lost or added. D's reading order equals main's on PDFBOX-2043, and on PDFBOX-1049 except for one line (the running header's page number reads after the second column).

### Synthetic suite

| Arm | Split | Selection macro-F1 | Contaminated traces | Successor accuracy | Glyphs lost / added | Pointer p95 | Preparation p95 (mixed) |
|---|---|---|---|---|---|---|---|
| A main | dev / held-out | 0.685 / 0.703 | 15 / 15 | 20.5% / 21.7% | 0 / 0 | 0.076 / 0.052 ms | 17.1 / 14.6 ms |
| B #9325 | dev / held-out | 0.938 / 0.939 | 13 / 10 | 40.6% / 40.6% | 0 / 0 | 0.036 / 0.037 ms | 8.9 / 8.8 ms |
| First redesign | dev / held-out | 0.883 / 0.884 | 15 / 13 | 40.6% / 40.6% | 0 / 0 | 0.001 / 0.002 ms | 1.8 / 1.5 ms |
| D redesign | dev / held-out | **1.000 / 1.000** | **0 / 0** | **100% / 100%** (552/552) | 0 / 0 | 0.004 / 0.004 ms | 0.83 / 0.83 ms |

Each split has 32 traces and 552 successor pairs. The last column was measured before the harness timed layout and index apart: each value is one p95 over 16 layout samples and the 8 column-layer index samples, without the table layers' index, so it is neither a layout nor a whole preparation time. Rerun to read `layout-p95-ms` and `index-p95-ms` in its place. The held-out seeds were not used while developing D. They share the two generated layout families (columns with a spanning heading, and a three-column table), so they show no generalization to other document families.

### Ablations of D

Each layout row removes one component and keeps everything else: they were measured by reverting that component's call in a local build. The policy rows use `SELECTION_BENCH_POLICY`, and are compound comparisons, not single components. `rows` also presses on the nearest glyph (`PageText::nearest`) where D takes the glyph under the pointer first (`SelectionLayout::press`), as main and #9325 do. The `flow` row was measured when its table branch still took `visual_between` rows with a reading-order range when they failed; the harness now takes the table's rows (`table_rows`) as D does, so that row's fixture result needs a rerun before it is read as the cost of rows from short lines alone.

| Without | Synthetic F1 (dev / held-out) | Successors | Fixtures | What fails |
|---|---|---|---|---|
| Nothing (D) | 1.000 / 1.000 | 552/552 | 6/6 | |
| Grid rows (`join_grid_rows`) | 1.000 / 1.000 | 224/552 | 6/6 | Tables read column by column |
| Geometric pieces for XY-Cut++ (`clustered`) | 0.736 / 0.664 | 432/552, 440/552 | 6/6 | Headings drawn out of order split at the gutter |
| Shared stretch of running text (`is_gutter` level) | 1.000 / 1.000 | 552/552 | 5/6 | PDFBOX-2043 row split |
| Occupied valleys (`occupied`) | 1.000 / 1.000 | 552/552 | 5/6 | PDFBOX-1049 contents interleaved |
| Running-text guard on grids | 1.000 / 1.000 | 552/552 | 6/6 | Only `a_table_beside_running_text_does_not_take_its_lines` |
| Running text holds the drag, and presses on the nearest glyph (policy `rows`) | 0.940 / 0.940 | 552/552 | 5/6 | Drags into the gutter take the next column (PDFBOX-2000) |
| Rows from short lines, and rows of a table by position (policy `flow`, before the table branch took `table_rows`) | 1.000 / 1.000 | 552/552 | 5/6 | Table row drag (PDFBOX-980) |

### Targets not met or not measured

- Acrobat comparison: not measured. The manual protocol below has not been run by an independent reviewer.
- Issue #2387's original PDF, KenM76's original document and the reviewer's 1,022-page corpus: unavailable, not reproduced.
- OmniDocBench, DocLayNet and the pdf.js corpus: not evaluated.
- Selection F1 and successor accuracy above 99% hold on the synthetic suite only. Real documents have only the six pass/fail checks, without per-glyph annotation.
- Pointer timings cover selection computation only, not UI frames, painting or clipboard.
- RTL column order, vertical writing, multi-line table cells and two-column tables have no generated family yet.
