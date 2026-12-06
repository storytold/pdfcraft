# Text layout and selection architecture

PdfCraft reconstructs text from the PDF's Unicode glyphs and page-space geometry. PDF tags and optional local vision analysis contribute to the layout before selection begins. Measurements are in [Text selection benchmark](text-selection-benchmark.md). [Model contract and setup](text-selection-model.md)

```text
PDF glyphs and quads ─────┐
PDF Structure and MCIDs ─┼─► Early semantic fusion ─► Layout reconstruction ◄── Table grids (rulings, tags,
Page raster and D²RO ────┘                                  │                     recognized table crops)
                                                            ▼
                                                   PageLayout graph ◄── Page furniture across pages
                                                            │
                                                            ▼
                                           SelectionLayout and hit testing
                                                            │
                                                            ▼
                                                        Selected
                                                            │
                                                            ▼
                                        Copy / Find / Highlight / Markup / Table copy

Background: inference scheduler · analysis cache · one RTen session per model · native fallback
```

| Stage | Modules | Responsibilities |
|---|---|---|
| Native extraction | `text/device.rs`, `text/provenance.rs` | Read Unicode, oriented quadrilaterals and writing directions in displayed page coordinates. The diagnostic snapshot records paint and draw evidence, including MCIDs, annotations and thin rulings. |
| Structure | `text/structure.rs`, `text/ruled.rs` | Resolve page-scoped MCIDs through StructParents and the ParentTree with RoleMap aliases. Recover tagged table rows, headers, cells and spans where the structure is consistent. A page drawing Form XObjects or tiling patterns keeps its tags unless one of them marks content with an MCID of its own. Closed, intersecting vector grids can supply untagged cells, including empty cells. |
| Model | `text/vision/`, `raster.rs` | Run pinned PP-DocLayoutV4 locally in RTen. Map scored polygons, D²RO ranks and successor relations into page space. An optional Table Transformer reads each confident table region on its own crop and returns rows, columns, merged cells and header rows. |
| Tables | `text/vision/table.rs`, `text/ruled.rs`, `text/graph.rs` | Turn recognized rows and columns into a grid, then place each native word in the cell it overlaps most, the same cell membership tags and rulings give. Tags win over rulings, rulings over a recognized grid, and any of them over a table inferred from aligned lines. |
| Document | `text/document.rs` | Find page furniture, the lines of a page's outer bands that repeat, figures aside, at the same place within two pages. |
| Early semantic fusion | `text/fusion.rs`, `text/device.rs` | Pair reliable regions with native glyphs before joining fragments. Matching tags take precedence. Native geometric lanes constrain semantic grouping and order. |
| Reconstruction | `text/layout.rs`, `text/xycut.rs`, `text/fragments.rs` | Identify lines, paragraphs, geometric columns and grids. Repeated margin ordinals keep their own reading lane. Native layout holds when evidence is weak or conflicting. |
| Semantic graph | `text/graph.rs` | Assign lines to regions, flows and paragraphs. Track table topology and preserve flow continuity across compatible separate regions. |
| Selection | `text/selection.rs`, `text/words.rs` | Hit native glyph quads with a spatial index. Resolve endpoints and grapheme clusters, then produce a reading-order range, disjoint flow pieces, visual rows or addressed cells. A double click takes a word by Unicode word boundaries within the run of glyphs set without a gap, with ICU4X dictionaries for scripts written without spaces. |
| Viewer | `ui-egui/src/canvas/{cache,selection}.rs`, `state.rs` | Keep each page's text and index together. Paint and markup use the same resolved glyphs as Copy. Find matches the active page text and highlights its ranges. A selection across pages leaves out the furniture of the pages it passes. |

A drag through whitespace stays in its current prose flow. Entering another flow over its glyphs permits an intentional crossing. Inside an inferred table, visual rows are scoped to that table. With topology recovered from tags, a closed grid or a recognized grid, pointer selection follows logical cell order and Copy emits tabs between cells and newlines between rows; a merged cell is followed by an empty field for each further column it covers, so pasted columns stay aligned. The direction of a drag leaves this copy order stable. Across pages, the running heads, folios and notices found by repetition are omitted from highlight, Copy and markup alike, except a furniture line the selection starts or ends on.

`PageRenderer::selection_page` supplies the text and graph together. The viewer publishes native text first. An opt-in background queue analyzes visible pages and promotes a glyph-equivalent hybrid snapshot only while the matching native snapshot is current and the page is outside active selection. Promotion requires that every native table survives, either as an equivalent table or, for a table inferred only from aligned lines, inside a table with addressed cells. This keeps inference outside the gesture path and allows Find to refresh on promotion.

The queue runs the models only where layout evidence can change the page: several native flows, a table or contents region, a turned line, or a line with a gap a gutter or a cell boundary could fill. A page of one flow of plain lines stays native. Each finished analysis is kept in the per-user cache folder (`Layout`), keyed by SHA-256 of the document bytes, the page, the settings that change its picture and both model revisions, so a reopened document is not analyzed again. Cache entries are validated when read and pruned to 4,096 files.

## Implementation choices

The renderer and viewer share the native and hybrid entry point. The text interpreter remains responsible for Unicode and geometry, `PageLayout` owns structure, and `SelectionLayout` adds the spatial and flow indexes for interaction. `Selected` resolves those indices for text and quad assembly. Column and multipage gestures enter this representation through the viewer adapter. The benchmark uses the same renderer and selection paths. Legacy text extraction remains available to callers that only need serialized text.

Native geometry and table tags are immediately available when present. Early image evidence can separate text regions before fragments merge. Late image evidence can classify the existing regions with identical serialized text. On the original magazine, early fusion changed the order on 52 pages and progressed further from PDF.js's sequence on average. The mandatory PDFBox probes passed in both modes. These findings, together with the inference cost, support leaving model use optional. [Benchmark comparisons](text-selection-benchmark.md)

## Alternatives investigated

- Multiscale XY-Cut++ addresses complex page layouts through recursive whitespace cuts, masking and multimodal regions. PdfCraft uses bounded native gutter analysis so a user can select text as soon as the PDF layer is ready. Bottom-up nearest-neighbor grouping, as documented by PdfPig, is another way to recover lines from local geometry. The six historical and four review checks validate specific layout fixes. Neither alternative has a head-to-head run on the full corpus here. [XY-Cut++](https://arxiv.org/abs/2504.10258) · [PdfPig layout analysis](https://github.com/UglyToad/PdfPig/wiki/Document-Layout-Analysis/71f4b6f40f74c0cdc5e8d461c449940dec9d791f)
- Line-level sequence models and graph path cover can exploit language where two continuations look geometrically plausible. LayoutReader trains on Word-derived pairs, and the path-cover work scores successor candidates at line level. PP-DocLayoutV4 supplies region order and successor scores from the same inference already used for detection. A complete local chain is required because a region rank alone does not establish glyph-level continuation. [LayoutReader](https://aclanthology.org/2021.emnlp-main.389/) · [Line-level path cover](https://arxiv.org/abs/2607.01018)
- Native grid recovery uses intersections and glyph occupancy, and native tags can describe spans and header cells, but on the pinned PubTables-1M samples they address only 7 of 35 and 9 of 44 tables. Table Transformer v1.1, a detection model, returns rows, columns and merged cells as boxes in one pass, which native glyphs drop into without any text from the model. End to end, after PP-DocLayoutV4 detection, it addressed 33 of 35 development tables and 39 of 44 holdout tables at 148 ms a crop in RTen, so it is the optional second model. TableFormer V2 (docling-project, Apache-2.0) and SLANeXt (PaddlePaddle) emit OTSL or HTML structure tokens one at a time; TableFormer V2 is published as a preview with no official ONNX graph, and SLANeXt's documentation marks its cell boxes unusable, so either would need further decoding and, for SLANeXt, a cell detector before native glyphs could be placed. Neither was run here. Granite-Docling and PaddleOCR-VL are page-level vision-language models, far heavier than one crop pass. [PubTables-1M](https://arxiv.org/abs/2110.00061) · [Vector and word alignment in pdfplumber](https://pdfplumber.dev/tables/) · [TableFormer V2](https://huggingface.co/docling-project/TableFormerV2) · [SLANeXt](https://paddlepaddle.github.io/PaddleX/latest/en/module_usage/tutorials/ocr_modules/table_structure_recognition.html) · [Table results](text-selection-benchmark.md#table-structure-end-to-end)
- Running heads and folios are found by repetition across pages, the signal a tagged PDF would give as pagination artifacts. The layout model's Header and Footer classes label only pages it analyzed. Repetition needs no model and works on untagged files. Facing pages alternate their folios, so neighbors up to two pages away are compared.
- Memory-mapped zero-copy archives were considered for the analysis cache. Mapping a file requires `unsafe`, which this workspace forbids. An entry is a few kilobytes read once per page, so a validated byte codec reads it in microseconds. The SHA-256 dependency already present for model verification hashes the document once per analysis. That costs milliseconds, against about one second of inference saved.
- Adobe's public PDTextSelect API exposes disjoint character or word ranges and separate text and quad enumeration. PdfCraft derives grapheme boundaries using Unicode segmentation and keeps the glyph membership for text and quads in the same resolved selection. [PDTextSelect API](https://opensource.adobe.com/dc-acrobat-sdk-docs/acrobatsdk/apireference/PD_Layer/PDTextSelect.html) · [Unicode text segmentation](https://www.unicode.org/reports/tr29/)

## Invariants and limits

- Text and marking quads come from the PDF. The viewer checks the full glyph and quad multiset before adopting hybrid output.
- One active text snapshot owns the indices used by Select, Copy, Find and markup. Search retains exact text-match boundaries for replacement and expands painted geometry to whole graphemes.
- XY-Cut++ bounds mask and gutter comparisons, recursion and valley candidates. Structure lookup bounds tree nodes, MCIDs, rows, columns and parsed table entries. Fusion checks pair budgets before comparing glyphs or sampled lines against the maximum 300 model regions.
- D²RO applies to native fragment groups only when a complete, high-confidence local chain exists. Raster-only pages retain any available native text. Model deformation parameters are decoded for diagnostics.
- The structure path skips tag assignment on a page whose Form XObjects or tiling patterns mark content with MCIDs, or cannot be read within 256 streams and 4 MiB, because the interpreter does not report which stream a marked sequence came from. Vector reconstruction accepts bounded, closed axis-aligned grids with repeated occupied cells. A recognized grid needs two rows, two columns and four occupied cells, and is not used where it covers glyphs placed by tags or rulings, or turned text. Article beads, multi-column RTL order and some vertical layouts still need work.
- The graph encodes table, line, paragraph, region and flow membership. Its page-wide successor index still follows reconstruction order. Explicit article, section, heading and figure-caption relationships need separate graph support, as does a solver that weighs structure-tree order, D²RO and geometry against each other.
- Furniture is found among the pages the viewer has read, up to two either side. A selection across pages that is copied while some of its pages are unread is read off the UI thread and keeps their furniture.

## Work bounds

The page snapshot builds its hit tree, sorted flow rows and cell runs once. A gesture can query the relevant index, and copying or painting time still grows with the number of selected glyphs. The nearest-glyph fallback can scan a whole page. Table detection examines a bounded prefix before extending a successful candidate, and flow continuity looks back through a bounded number of regions. Model assignment skips pages above its comparison budget. The rulings pass accepts at most 512 candidate strokes and 100,000 grid-to-glyph checks, the PDF structure walk caps depth and entries, and D²RO caps cycle-removal work. Each source can fall back to the remaining evidence when it reaches its limit.

The viewer keeps up to 24 extra text pages beyond the visible, selected and matched pages. Active Find deliberately keeps all extracted text to avoid repeated extraction during search. That path remains an opportunity for further memory work on long documents. The models use a separate worker queue and one process-wide loaded checkpoint each. Table recognition looks at the eight most confident table regions of a page at most. Furniture is computed at most once per page and pass, and only for a selection that spans pages.
