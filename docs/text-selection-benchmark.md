# Text selection benchmark

The render example uses the viewer's `PageRenderer::selection_page` entry point. Its same-page pointer adapter exercises the selection engine and checks graph coverage, selected glyph membership and native quads. It measures extraction, index preparation and pointer computation. UI frame, painting and clipboard latency require an interactive measurement.

## Reproduce

From the repository root, run the following with a release build on each revision. Use the same compiler, build profile, fonts, machine, and fixture bytes across revisions. Point `fixture-dir` to an external directory.

```sh
cargo run --release -p pdfcraft-render --example selection_bench -- synthetic
cargo run --release -p pdfcraft-render --example selection_bench -- synthetic-lines 11
cargo run --release -p pdfcraft-render --example selection_bench -- regressions <fixture-dir> --strict
cargo run --release -p pdfcraft-render --example selection_bench -- inspect <file.pdf> <page>
cargo run --release -p pdfcraft-render --example selection_bench -- trace <file.pdf> <page> 195 307 195 339 195 415 195 437
cargo run --release -p pdfcraft-render --features layout-model --example selection_bench -- hybrid <fixture-dir> <inference.onnx> --strict
cargo run --release -p pdfcraft-render --example selection_bench -- document <file.pdf>
cargo run --release -p pdfcraft-render --features layout-model --example selection_bench -- document-hybrid <file.pdf> <inference.onnx>
cargo run --release -p pdfcraft-render --features layout-model --example selection_bench -- document-hybrid <file.pdf> <inference.onnx> --ablate
cargo run --release -p pdfcraft-render --features layout-model --example selection_bench -- tables <file.pdf> <page> <inference.onnx>
cargo run --release -p pdfcraft-render --example selection_bench -- furniture <file.pdf>
cargo run --release -p pdfcraft-render --example selection_bench -- corpus <pdfjs-checkout>/test/pdfs
cargo run --release -p pdfcraft-render --features layout-model --example selection_bench -- vision-images <raster-manifest.tsv> <inference.onnx>
```

`synthetic-lines SEED` prints one seed's generated layers line by line, and each trace's extra and missing glyphs. Set `SELECTION_BENCH_POLICY=rows` or `SELECTION_BENCH_POLICY=flow` to compare pointer strategies on the same layout. The strategies vary both hit testing and range construction. `rows` takes the nearest glyph and visual rows everywhere, as main and the initial version of PR #9325 did. `flow` holds every drag to its flow and takes rows only in table regions, as the first redesign did.

Coordinates are top-left display-page points at native scale and default viewer rotation. Pages are one-based. The first point is the initial press, with subsequent points supplied in gesture order. `inspect` prints line index, logical glyph range, native-coordinate bounds and text for planning manual cases. `trace` prints selected glyph quadrilaterals and escaped clipboard text for each supplied move. These commands print document text to stdout, so keep the resulting traces local when using third-party documents.

The checked-in harness adapter matches the engine alongside it. To compare older revisions, port the relevant subcommand and its adapter to the target revision. Older trees lack the shared graph, model APIs and some benchmark modes. On main `dc3ad35f` and PR #9325 `272f664a`, use `PageText::nearest` for both press and move, then query `visual_between` with the pointer x. On PR #7745 `46880118`, use `nearest` for press and `nearest_from` for moves. Pass the head center x into `visual_between` when `beside_column(head, x, head_y)` is true or when `nearest(x, head_y)` is outside the head's line. Otherwise use the pointer x. For those three baselines, `visual_between` returning no row selection means an inclusive anchor–head reading-order range. Each tracks the respective `crates/ui-egui/src/canvas/selection.rs` implementation, limited to a single page with default viewer rotation.

The strict fixture modes check source hashes, readable complete pages, annotated results and glyph invariants. The raster manifest has four tab-separated columns, image ID, pixel width, pixel height and a relative path to interleaved RGB bytes. Its output includes the raster SHA-256, region labels, confidences and coordinates.

Set `SELECTION_BENCH_TIMING=1` for per-stage durations with the model and `SELECTION_BENCH_TEXT=1` for escaped page text in the document and corpus reports. The latter is intended for local differential comparisons. The `tables` command prints reconstructed row and column spans, cell text and geometry for a page, and with a model each detected table region with the grid recognized in it. Set `PDFCRAFT_TABLE_MODEL` to the verified table model for every model mode to recognize table grids as the viewer does; `--ablate` then adds a `tables` arm. The hybrid modes apply the viewer's inference scheduler and report `vision-skipped` for pages left native.

For the headless viewer benchmark, set `PDFCRAFT_SELECTION_BENCH_PDF` to the verified original magazine. Use a fresh process for each mode and set `PDFCRAFT_LAYOUT_MODEL` only for the run with the model enabled.

```sh
cargo test --locked -p pdfcraft-ui-egui --features layout-model --test it -- column_select::selection_frames_on_the_original_magazine --ignored --exact --nocapture
```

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
| [PDFBOX-5047-E5ZRPQDP6OYLCMNJ52PGMUTT6EONJQ5D.pdf](https://issues.apache.org/jira/secure/attachment/13017066/E5ZRPQDP6OYLCMNJ52PGMUTT6EONJQ5D.pdf) | `5b4c459e13ec386e7b0b516c98d8e0832cbb2ceb48d18a4469fa1252c72dad23` | 1 |
| [PDFBOX-5091-single_page.pdf](https://issues.apache.org/jira/secure/attachment/13019517/single_page.pdf) | `0a5604d96785ff2dd64c65507e3361d337ec251fdd28669583759575f8bd178f` | 1 |
| [polish2.pdf](https://issues.apache.org/jira/secure/attachment/12456187/polish2.pdf) | `c0dd3f79c285cd3f67a73a379e03da02363d39d300153a504a1bc5286e0746e7` | 2 |
| [issuedFilePDF.pdf](https://issues.apache.org/jira/secure/attachment/13075219/issuedFilePDF.pdf) | `17b6a9e5f08f46d77d45faac2663d17ac897cd3bd36c7aaa1df173fd0fc1750c` | 1–3 |
| [simeiteisi12.4.pdf](https://issues.apache.org/jira/secure/attachment/12590799/simeiteisi12.4.pdf) | `c349efbbcd0d3c71ae54f36e2246874031879bd346728296587ad2426d561a83` | 1 |

Two reading-order probes use public reviewer annotations on the commission table and table of contents. The commission check tests the logical line identity of the name cell and printed row ID. The contents check tests adjacency of the two lines of one entry. Four pointer probes use independently specified physical regions on the PDFBox files: the magazine's first lower column, the newspaper's rightmost upper column, the paper's first column, and one table row across cells. For each of 24 moves, every selected glyph center must be in the annotated region. The final set must contain more than five glyphs and reach the endpoint. These are geometric integrity checks and do not assign per-glyph recall scores. [Reviewer report](https://github.com/storytold/pdfcraft/pull/9325#pullrequestreview-6202791263)

The issue #2387 PDF returned HTTP 403 at its publisher link during acquisition. This suite does not count it as reproduced. The original credit-column test PDF and the exact 1,022-page reviewer corpus and analysis script were not published in the inspected review threads. The first review added two fixtures to the original six. The latest review adds three more, covering split words, detached code line numbers and numbered list entries. [Issue #2387](https://github.com/storytold/pdfcraft/issues/2387) · [Credit-column report](https://github.com/storytold/pdfcraft/pull/9325#issuecomment-7418805008)

## Read the results

- `page` records document and page, glyph and line counts, reading-text FNV-1a, a sorted native glyph/quad multiset FNV-1a, elapsed extraction time in ms, and truncation. Compare both hashes to distinguish ordering changes from representation changes. Finite-width diagnostic hashes are not proof of identity.
- `pointer` records an unscored 192-move sample per nonempty page and p95 endpoint selection time in ms. The timer starts after anchor setup and stops before text assembly and painting. Page extraction time includes reading-order construction.
- `check` rows are the annotated pass/fail probes. Use their booleans independently of the unscored page and timing rows.
- `synthetic` splits a fixed list of pseudorandom seeds into development and held-out sets. Each seed varies font size, spaces between columns, spacing between lines, ragged edges and input glyph permutation. The annotation is emitted by the typesetting recipe and does not consult the engine. A synthetic identity is Unicode string plus exact box coordinates. Compare successor pairs of distinct run labels. Selection F1 is the mean of per-trace final glyph-set F1. Contamination counts traces with a glyph outside the annotation at any sampled point. `glyphs-lost` and `glyphs-added` compare the full page against the generated source. The layout and adapter preparation p95 values are separate from drag timings.

The synthetic cases cover straight left-column selection into whitespace, reversal, intentional crossing and structured three-cell rows. Seeds vary parameters within those two layout families. Results do not establish accuracy on unseen document families, real multilingual PDFs, or independently annotated corpora such as OmniDocBench and DocLayNet.

## Manual differential with Adobe Acrobat

Use the same PDF (verify SHA-256), 1-based page, zoom, viewer rotation, OS display scaling and page-content crop in each viewer. In both viewers set selection mode to text. Convert each native page point to screen coordinates by scaling and translating relative to the displayed page corners. Place the press and move through the points in order, at the same speed. Repeat in both directions. Keep native page points as the record, as window placement and chrome can move screen coordinates.

While the selection remains visible, capture a screenshot with both page corners or visible calibration marks. Copy to plain text and record the Unicode code points and whitespace without rewrapping. Run `trace` on PdfCraft to save its native geometry and text. A reviewer can assign glyph IDs from the reference page and compare inclusion, order and matched quads against both viewers. Record ambiguous endpoints before scoring. Change zoom and compare stability separately. Exclude machine clipboard integration and antialiasing differences from the glyph-set score.

A results record should include PDF SHA-256, page, application versions, screen scaling and zoom, press and move coordinates, copied text, highlighted glyph annotations, excluded ambiguous glyphs, and reviewer identity. Use the same geometry annotation for both viewers. No Acrobat measurement was made in the development session.

## Current local models

Windows x64, release, with [these model files](text-selection-model.md). Both native and hybrid passed all 17 checks across 11 verified PDFBox fixtures. The hybrid run retained native layout on page 2 of `polish2.pdf` under the reading-order and table guard. The synthetic held-out set scored macro F1 1.000 and 552/552 successors with no duplicate selections or missed glyphs. The 101-page magazine passed the glyph and geometry checks with 88 pages analyzed and 13 skipped.

The review manifest contains 1,017 distinct pages after removing five duplicates. Comparing native `tables` glyph records with `bccaa3ec2` gave identical text, printed rectangles and order on every page, including 12 empty pages. The comparison covered 4,109,609 non-whitespace characters. This checks preservation against the previous revision. Human review of reading order remains separate.

| Configuration | Combined model bytes | Matched / 44 | GriTS topology | GriTS content |
|---|---:|---:|---:|---:|
| Native | 0 | 9 | 0.188 | 0.188 |
| Earlier V4 + Table Transformer | 252,683,510 | 39 | 0.849 | 0.817 |
| PP-DocLayout-M + SLANet-plus | 31,281,870 | 39 | 0.836 | 0.768 |

The [same 44 verified tables](#table-structure-end-to-end) were reused for development checks, including testing different crop margins. These figures are exploratory. Unmatched tables score zero. The smaller models preserve the detection count, with lower cell content accuracy than the earlier pair. The content score falls short of the 0.80 target.

Two passes per detector over the 15 strict fixture pages in M, V4, V4, M order gave medians of 275.6 ms and 1,124.9 ms respectively for `rten-inference` (30 samples per detector, 75.5% reduction). This isolates the layout model. Rasterization, table analysis, model loading and interaction are separate. Background build load varied during the runs.

## Historical checkpoint results

Release builds on Windows x86_64-pc-windows-gnu (rustc 1.100.1), AMD Ryzen 7 PRO 4750G, the six attachments above, the same font configuration (no craft-fonts bundle) for every arm. A, B and C ran the copied harness with the adapters described under Reproduce. D is the published redesign at `ed6a66a8`. E is D plus PP-DocLayoutV4 evidence through `layout_graph_with_vision`. F is the unmeasured Acrobat comparison.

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

| Arm | Split | Selection macro-F1 | Contaminated traces | Successor accuracy | Glyphs lost / added | Pointer p95 | Layout p95 |
|---|---|---|---|---|---|---|---|
| A main | dev / held-out | 0.685 / 0.703 | 15 / 15 | 20.5% / 21.7% | 0 / 0 | 0.076 / 0.052 ms | 17.1 / 14.6 ms |
| B #9325 | dev / held-out | 0.938 / 0.939 | 13 / 10 | 40.6% / 40.6% | 0 / 0 | 0.036 / 0.037 ms | 8.9 / 8.8 ms |
| First redesign | dev / held-out | 0.883 / 0.884 | 15 / 13 | 40.6% / 40.6% | 0 / 0 | 0.001 / 0.002 ms | 1.8 / 1.5 ms |
| D redesign | dev / held-out | **1.000 / 1.000** | **0 / 0** | **100% / 100%** (552/552) | 0 / 0 | 0.004 / 0.004 ms | 0.83 / 0.83 ms |

Each split has 32 traces and 552 successor pairs. The held-out seeds were not used while developing D. They share the two generated layout families (columns with a spanning heading, and a three-column table), so they show no generalization to other document families.

### Ablations of D

The geometry rows isolate one change each. The two pointer strategies also differ in how they choose the focus glyph. The layout ablations were measured by reverting that component's call in a local build. The policy ablations use `SELECTION_BENCH_POLICY`.

| Without | Synthetic F1 (dev / held-out) | Successors | Fixtures | What fails |
|---|---|---|---|---|
| Nothing (D) | 1.000 / 1.000 | 552/552 | 6/6 | |
| Grid rows (`join_grid_rows`) | 1.000 / 1.000 | 224/552 | 6/6 | Tables read column by column |
| Geometric pieces for XY-Cut++ (`clustered`) | 0.736 / 0.664 | 432/552, 440/552 | 6/6 | Headings drawn out of order split at the gutter |
| Shared stretch of running text (`is_gutter` level) | 1.000 / 1.000 | 552/552 | 5/6 | PDFBOX-2043 row split |
| Occupied valleys (`occupied`) | 1.000 / 1.000 | 552/552 | 5/6 | PDFBOX-1049 contents interleaved |
| Running-text guard on grids | 1.000 / 1.000 | 552/552 | 6/6 | Only `a_table_beside_running_text_does_not_take_its_lines` |
| Running text holds the drag (policy `rows`) | 0.940 / 0.940 | 552/552 | 5/6 | Drags into the gutter take the next column (PDFBOX-2000) |
| Rows from short lines (policy `flow`) | 1.000 / 1.000 | 552/552 | 5/6 | Table row drag (PDFBOX-980) |

## Historical V4 and Table Transformer runs

These runs used the earlier providers. To reproduce them, use the matching code and weights from the history of this branch. Current builds use the two [lightweight models](text-selection-model.md).

### PDFBox and generated cases

Both native and hybrid passed all ten strict checks in the expanded suite. The four checks from the subsequent review cover abstract continuity and case-study continuity on PDFBOX-5047, plus header placement and all 29 complete table rows on PDFBOX-5091. Both modes also passed the historical six checks. Development and held-out selection macro-F1 were both 1.000, with 552/552 successor pairs per split and zero added or missing glyphs. [Subsequent review](https://github.com/storytold/pdfcraft/pull/9325)

The review fixes scope table drags to the endpoint table, test semantic zones as a candidate table grows, keep compatible prose fragments in a common flow across separate regions, bound failed table inference, compare staggered line spans in XY-Cut++, and count gutter occupancy only when glyph ink intersects the candidate gutter. A separate viewer regression holds the mouse button over text painted on a picture before beginning a drag and verifies both text and picture selection.

### Original 101-page magazine

`Scientific American - The Quantum Revolution.pdf`, SHA-256 `2637cf4b164cff5e4cd25376a42c8f277cb2f3efed56bddbeadc7bb1928d8611`. Both modes processed all 101 pages and preserved the exact 279,564-glyph multiset including native quads. There was zero truncation, hybrid fallback or invariant failure. Each mode evaluated 18,624 sampled pointer steps over 97 pages with text.

| Mode | Lines | Lines longer than 60 Unicode scalar values |
|---|---:|---:|
| Main `dc3ad35f` | 5,780 | 1,506 |
| PR #9325 checkpoint `272f664a` | 7,183 | 404 |
| PR #7745 `46880118` | 7,201 | 386 |
| Published redesign `ed6a66a8` | 7,173 | 408 |
| Early-fusion implementation, native | 7,175 | 407 |
| Early-fusion implementation, hybrid | 7,193 | 393 |

The long-line count is a proxy for possible fusion errors. It counts decoded per-line text. The original PR reported 1,124 to 84 fused lines from a separate historical `text_extract` procedure. The ablation uses the same model outputs for all supported arms. Geometry, native and late fusion serialized the same text. Late fusion assigned 304 non-body regions. Early fusion without D²RO and early fusion with D²RO also assigned 304 non-body regions and serialized the same text as each other, changing 52 pages relative to native. These counts leave reading-order and gesture accuracy unscored. [PR #9325](https://github.com/storytold/pdfcraft/pull/9325)

PDF.js 6.5.438 supplied an independent engine comparison via `getTextContent`. After NFKC and removal of whitespace, all arms had 90 identical character multisets and 13 identical sequences across 101 pages, with 0.9953 character Dice. The table reports normalized Levenshtein similarity across the 97 nonempty pairs. PDF.js gives one independent ordering with no glyph-set annotations for a gesture. [PDF.js API](https://mozilla.github.io/pdf.js/api/draft/module-pdfjsLib-PDFPageProxy.html)

| Arm | Mean sequence similarity | Median sequence similarity |
|---|---:|---:|
| Main | 0.456 | 0.314 |
| PR #9325 checkpoint | 0.797 | 0.910 |
| PR #7745 | 0.766 | 0.870 |
| Published redesign | 0.790 | 0.910 |
| Final native / late-only | 0.792 | 0.910 |
| Early / D²RO | 0.780 | 0.893 |

| Measurement | Native | Hybrid |
|---|---:|---:|
| Page index preparation, median / p95 | 0.843 / 1.659 ms | 0.681 / 1.497 ms |
| Per-page pointer p95, median / worst page | 0.001 / 0.181 ms | 0.001 / 0.197 ms |
| Raster, inference and D²RO, median / p95 | | 1,102.500 / 1,405.302 ms |
| Raster / RGB conversion / resize and preprocessing, median | | 33.279 / 2.269 / 20.306 ms |
| RTen inference, median / p95 | | 1,044.527 / 1,285.807 ms |
| D²RO decode, median / p95 | | 0.031 / 0.069 ms |
| Early glyph assignment and hybrid graph, medians | | 0.211 / 0.178 ms |
| Peak process working set, separate runs of the same benchmark | 21.97 MiB | 529.44 MiB |

The headless application harness dragged across body text on pages 10, 21 and 43 of the original magazine. All 24 drags per mode reproduced the selected text in the recording clipboard. Each mode measured 384 pointer frames. Median / p95 / max were 7.301 / 10.669 / 14.767 ms with native text and 8.533 / 12.277 / 20.745 ms with the model enabled. Across 24 Copy operations, the two-frame harness measured p95 34.291 ms native and 28.680 ms with the model enabled. This measurement excludes screen presentation and OS clipboard cost.

### Public benchmark subsets

The following runs use pinned official annotations and COCO bounding-box AP on resized images. Scores are limited to these subsets and the model-to-dataset label mapping.

| Benchmark | Sample | AP | AP50 | Table AP |
|---|---|---:|---:|---:|
| OmniDocBench | 50 of 1,651 pages, five per annotated source | 0.367 | 0.447 | 0.913 |
| DocLayNet v1.1 | 32 of 4,999 test pages, evenly spaced | 0.298 | 0.519 | 0.621 |
| PubTables-1M detection | First 32 official test image members, 38 tables | 0.818 | 1.000 | 0.818 |

OmniDocBench was pinned to `aa1ee96d106dbe53d0ae59474d75c6e6d9b53fec`. On overlapping order-annotated regions with IoU ≥ 0.5, 11,446 of 11,699 ordering pairs agreed. The overlap match covered 692 of 855 annotated regions used for this order measurement. This measures the model's region ordering. [OmniDocBench](https://github.com/opendatalab/OmniDocBench)

DocLayNet v1.1 was pinned to `5e89392376049f4d589ea339ed64468310ed5c3f`. List-item AP was zero, as the model has no matching list-item class. [DocLayNet v1.1](https://huggingface.co/datasets/docling-project/DocLayNet-v1.1)

PubTables-1M was pinned to `35b1c097807e0b07ec5313879b85956b7b3890db`. The table above measures detection. A separate structure sample used the first 20 articles with nonexcluded test annotations in the PDF archive order. Of 48 annotated tables, 35 were comparable after checking the original openly licensed PDF version, cell coordinates and native text against the dataset. At table IoU ≥ 0.5, native and guarded hybrid each matched 7 of 35, with mean GriTS topology and content of 0.182 over all 35 (misses score zero) and 0.912 over matched tables. Before the guard, early fusion matched 3 of 35 and scored 0.083 across the sample. The location metric was excluded because glyph quads describe ink and the labels describe complete allocated cells. [PubTables-1M](https://huggingface.co/datasets/bsmock/pubtables-1m) · [GriTS](https://www.microsoft.com/en-us/research/publication/grits-grid-table-similarity-metric-for-table-structure-recognition/)

A separate Table Transformer experiment used the annotated table crop and independent native word extraction on the same 35 tables. Its GriTS was 0.924 topology and 0.923 content, with a 155 ms median CPU analysis per crop. The additional checkpoint was 115,437,156 bytes. This establishes performance with known crop boundaries. At the time of that experiment the application used PP-DocLayoutV4 alone. The later V4 experiment used the table checkpoint on detected regions. [Table Transformer checkpoint](https://huggingface.co/microsoft/table-transformer-structure-recognition-v1.1-all)

The pinned PDF.js fixture revision `5d923c9600b1da6772cca2e167356b13b8a9aa9e` provided 989 PDF files. PdfCraft processed 1,835 pages. There were 17 unavailable documents, 17 truncated pages and zero internal graph invariant failures. Of the 1,828 pages shared with PDF.js 6.5.438, 1,597 had equal normalized character multisets and 1,366 had equal sequences. Character Dice was 0.984. Mean sequence similarity was 0.875 over 1,461 nonempty paired pages. Seven pages were available only in the PdfCraft output and 28 only in the PDF.js output. [PDF.js fixtures](https://github.com/mozilla/pdf.js/tree/5d923c9600b1da6772cca2e167356b13b8a9aa9e/test/pdfs)

### Table structure end to end

The same scorer and the same 35 verified development tables, now with the optional table model (`PDFCRAFT_TABLE_MODEL`) reading the tables PP-DocLayoutV4 detects on each page. No annotated crop is given: detection, cropping, recognition and native glyph placement all run as in the viewer. A holdout of the next 20 annotated test articles in the same pinned archive order (16 with one unambiguous article PDF, 44 verified tables) was scored only after the development runs, with the scorer unchanged (`scripts/prepare_holdout.py`, `scripts/score_holdout.py` in the session work folder).

| Arm | Development: matched / 35 | GriTS topology | GriTS content | Holdout: matched / 44 | GriTS topology | GriTS content |
|---|---:|---:|---:|---:|---:|---:|
| Native | 7 | 0.182 | 0.182 | 9 | 0.188 | 0.188 |
| Hybrid, PP-DocLayoutV4 only | 7 | 0.182 | 0.182 | 9 | 0.188 | 0.188 |
| Hybrid with the table model | **33** | **0.853** | **0.801** | **39** | **0.849** | **0.816** |

Unmatched tables score zero. Over the matched tables only, the table model scored 0.904 topology and 0.850 content on development and 0.958 and 0.921 on the holdout. The first development run kept the snapshot guard unchanged and matched 24 tables: the guard refused every hybrid page whose native graph had inferred even a fragment of a table, which the recognized table replaced. The guard now lets a recognized, addressed table absorb an inferred one and still requires every tagged or ruled table to survive. Recognition took 148 ms a crop in RTen after a 136 ms model load.

On the original magazine no table region reaches the 0.8 confidence the table model needs, so it ran on no page; native and hybrid output were identical to the earlier runs (0 order and 0 glyph-set differences on 101 pages, 7,175 and 7,193 lines). The ten strict PDFBox checks passed with the table model enabled.

### Inference scheduling and page furniture

With the viewer's scheduler, the hybrid magazine run analyzed 88 of 101 pages: the 13 pages of one native flow of plain lines were left native. On the earlier unscheduled run, which analyzed every page, none of those 13 changed. Of the 11 pages with two or three flows, the model had changed 4; of the 77 with more, 48. The scheduled run's output equals the unscheduled one on all 101 pages, and its total RTen inference time fell from 81.2 s to 69.3 s (median 800 and 785 ms a page; RTen ran faster in this session than in the earlier 1,045 ms measurement on the same machine).

`selection_bench furniture PDF` reports the page furniture a selection across pages leaves out. On the magazine it found 168 lines on 85 pages: the copyright notice on 84 pages, the even-page and odd-page folios (38 and 29), and 14 running section heads. No line of body text was among them. The PDF.js corpus run after the Form XObject scope change gave the same glyphs and the same serialized order as before on all 1,835 pages, with zero invariant failures.

### Outstanding verification

The reviewer manifest lists 1,022 page references, covering 1,017 distinct document/page pairs. The original #2387 PDF and the exact credit-column sample remain unavailable. Independent Acrobat traces, full official dataset runs, real-document per-glyph selection annotations and production display and clipboard timings are outstanding. [Manual Acrobat differential](#manual-differential-with-adobe-acrobat)

### Build and application test coverage

After the table, furniture, scheduler, cache, word and Form XObject changes, the renderer passed all 781 library tests with `layout-model`, and the ten strict PDFBox checks passed natively and with both models. The synthetic splits still scored macro-F1 1.000 with 552/552 successors and no glyph lost or added. The application integration suite ran 1,664 passes, 10 ignored and 6 failures: the five localized decimal-input failures listed below, and one signing test that timed out waiting for page rendering under the full suite's load and passed three of three runs on its own. Selection-related application tests passed 247 of 247, including 19 of 19 column-selection cases and the text-over-picture gesture. Clippy with warnings denied passed for the renderer and the viewer with and without the model feature, as did the desktop check with the model, formatting and the WebAssembly renderer check; the latter reports five warnings in raster pool code this work does not touch. The earlier record follows.

The renderer passed all 775 library tests with `layout-model`. Application tests passed 19 drag and selection cases and the text-over-picture gesture case. The four viewer virtualization checks passed. An earlier integration run in this worktree recorded 1,665 passes, five failures in localized decimal input and nine ignored tests. The same five failures reproduced on an older local binary whose exact source revision could not be established. Desktop checks succeeded with and without the model, along with a WebAssembly renderer check and Clippy with warnings denied for the changed libraries and renderer examples.
