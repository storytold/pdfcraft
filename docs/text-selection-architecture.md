# Text layout and selection architecture

PdfCraft reads a page's text from the PDF's own glyphs and builds everything a selection needs on top of them: reading order, a layout graph, and a hit-test index. A layout model can add evidence, but never replaces native text. This document describes the pipeline, its invariants and bounds, and what is still missing. Measurements are in [text-selection-benchmark.md](text-selection-benchmark.md). The optional model is described in [text-selection-model.md](text-selection-model.md).

## Pipeline

```text
PDF ──► native extraction ──► reading order ──► PageText ──► PageLayout ──► SelectionLayout ──► Select / Copy / Highlight
          (device.rs,           (layout.rs,       (glyphs,     (graph.rs,     (selection.rs:       (canvas/selection.rs,
           provenance.rs)        xycut.rs,         lines,       regions,       spatial index,       page_select.rs)
                                 fragments.rs)     word gaps)   tables,        flows, drag policy)
                                                                flows)
                                         page raster ──► layout model ──► fusion.rs ──┘ (optional evidence)
```

| Stage | Module | What it does | Status |
|---|---|---|---|
| Native extraction | `text/device.rs`, `text/provenance.rs` | Each glyph's Unicode text (ToUnicode, encodings, ActualText), its em-box quad and writing direction in displayed page space. On request (`PageRenderer::text_snapshot`) it adds the draw records behind each glyph: draw ordinal, baseline, vertical-font and Type 3 flags, paint mode (fill, stroke, clip, invisible), clip bounds, MCID, annotation appearance. It also records thin ruled lines. | Implemented. Missing: structure tree (ParentTree), article beads, font object identity, content-stream offsets. Layout does not use MCIDs or rulings yet. |
| Reading order | `text/layout.rs`, `text/xycut.rs`, `text/fragments.rs`, `text/taix.rs` | Builds segments in content order, then XY-Cut++ page regions over geometric line pieces (`clustered`), so the result does not depend on drawing order. Same-baseline fragments are joined, rows of a grid are read across (`join_grid_rows`), paragraphs are formed as blocks, and blocks are ordered within each region. | Implemented. Deterministic and bounded. |
| `PageText` | `text.rs` | Glyphs in reading order, line numbers, word gaps. Public fields are unchanged. Search, Copy and the existing selection framework read it. | Unchanged contract. |
| Layout graph | `text/graph.rs` | `PageLayout`: regions (text, table, contents, caption…), paragraphs, lines, table rows and cells, reading flows. `text_clusters` maps grapheme clusters to glyphs many-to-many (ligatures, combining marks). | Implemented. Flows are contiguous runs of reading order. |
| Fusion | `text/fusion.rs` | `layout_graph_with_vision` assigns each native line to the model region covering its glyph quads: clipped area of at least 0.8, a margin of 0.12 over other kinds, structural kinds at confidence 0.8 or more. It then rebuilds the graph with those boundaries and kinds. No glyph moves, joins another line or is dropped. | Implemented as a library API. Not used by the app yet. |
| Selection | `text/selection.rs` | `SelectionLayout`: a bounded k-d tree over glyph quads for hit tests, per-flow line rows for nearby whitespace, and the drag policy (`press`, `drag` → `Selected`). | Implemented and used by the canvas. |
| Consumers | `ui-egui/src/canvas/selection.rs`, `page_select.rs` | The Select tool calls `SelectionLayout::drag` on every pointer move. Highlighting, Copy and markup quads read the same `Selected` glyphs. | Implemented for single-page drags. Keyboard selection and multi-page drags use the framework's reading-order range. |

## The drag policy

A selection is an anchor glyph and a focus position. `SelectionLayout::drag` returns what the drag covers, as `Selected::Range`, `Selected::Flow` or `Selected::Rows`.

- **Running text holds the drag.** A flow with lines of running text (at least eight line heights long) keeps the drag while the pointer is in whitespace beside or below it: the selection ends at the flow's nearest glyph. Once the pointer is over another flow's glyphs, the drag crosses. Into running text, reading order runs on from the anchor; into a table, the drag takes rows.
- **Tables, forms and short lines select by rows.** From a flow that is not running text, the focus is the glyph under or nearest the pointer. `PageText::visual_between` takes visual rows where reading order would not follow them. Inside a region the graph knows to be a table, `PageText::table_rows` takes the rows even when the cells look like running text. Copy tab-separates the cells either way.
- **No inference during a gesture.** The policy reads only the immutable `SelectionLayout` built with the page's text. A model, when used, contributes to that layout before the gesture starts.

## Invariants

- Every native glyph is emitted exactly once, in one line. Fusion and selection never add, drop or duplicate glyphs. The synthetic benchmark checks glyph multisets, and `hostile_layout_evidence_keeps_every_native_line` checks this under malformed model output.
- Highlighting uses the glyphs' own quads (`PageText::selection_quads`), never model boxes. Copy and highlighting read the same `Selected`.
- Ties are broken by position and index, so the same input always gives the same order.

## Bounds

| Bound | Where |
|---|---|
| Redraw checks, fragment neighbours (48), block frontier (96) | `layout.rs`, `fragments.rs` |
| XY-Cut++ mask budget (20 M pairs), gutter budget (4 M pieces), depth 48, 8 valleys tried | `xycut.rs` |
| Grid search: 50,000 segments per region; O(n log n) row sweep | `fragments.rs` |
| Fusion: 300 predictions, 100,000 line × prediction pairs, 24 sampled glyphs a line | `fusion.rs` |
| Model input: 1,200 px longest side, one inference at a time, fixed 800 × 800 tensor | `vision/` |
| Hit index: leaves of 12 glyphs, non-finite boxes excluded | `selection.rs` |

## Known limitations

- Two-column grids (label and value, two lists side by side) still read column by column. A drag across them takes rows, but reading order and Copy of the whole page follow columns. Telling a two-column table from two lists needs evidence the geometry alone does not give, such as tags, rulings or the model's table regions.
- Tables with multi-line cells are not joined into rows. Their cells keep column order.
- Regions are read left to right, so a right-to-left page with columns reads its columns in the wrong order.
- Flows are contiguous. `Selected::Flow` and `SelectionLayout::flow_ranges` support disjoint pieces, but the graph does not yet reconnect a column interrupted by other text.
- Structure tags, rulings and MCIDs are extracted but do not inform layout.
- The layout model is not wired into the app: there is no opt-in setting and no per-revision cache of its results. It runs on CPU only, natively only, and its successor logits are not decoded.
- On PDFBOX-1049 the running header's page number reads as its own line, after the second column (main reads it with the header).
