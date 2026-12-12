# Optional page layout model

The native `pdfcraft-render/layout-model` feature makes PaddlePaddle PP-DocLayoutV4 available to background page analysis. The Rust provider renders no text of its own. It returns labelled quadrilaterals and confidences that can inform layout classification while text, hit positions, selection geometry and permission checks come from the PDF.

## Install and verify

Download [the pinned inference.onnx](https://huggingface.co/PaddlePaddle/PP-DocLayoutV4_onnx/resolve/70eac53301e3c064b848e7c9ec89b30a6f8d65ff/inference.onnx) to a local path. The file is 136,864,450 bytes. Verify SHA-256 `88729081d05408c7435a0c8766dc62f03d655767cca220bae00742e7a0cdf49a`. The loader checks both size and checksum before parsing the exact checked bytes. The release identity comes from the [publisher's revision and LFS metadata](https://huggingface.co/api/models/PaddlePaddle/PP-DocLayoutV4_onnx/revision/70eac53301e3c064b848e7c9ec89b30a6f8d65ff?blobs=true).

```sh
cargo run --release --locked -p pdfcraft-render --features layout-model --example layout_model -- /path/to/inference.onnx --synthetic 0 8
```

The sample generates a one-page two-column PDF in memory. To check a local document, replace `--synthetic` with its path and give a zero-based page index. The final argument is the number of repeated measurements.

The model is deliberately user-supplied. Keep one loaded session, prepare only needed pages on a background worker, and consume results from the same document revision as the native glyphs. A provider and any owning page cache should distinguish document revisions and provider revisions. Preserve the active selection snapshot through the end of its gesture. Model initialization and inference have no network calls. Standard builds and wasm32 builds retain the native layout path. The browser does not instantiate this Rust provider.

## Model contract

The [configuration](https://huggingface.co/PaddlePaddle/PP-DocLayoutV4_onnx/blob/70eac53301e3c064b848e7c9ec89b30a6f8d65ff/inference.yml) defines RGB, bicubic resize to 800×800 regardless of aspect ratio, normalized values from 0 to 1, and 25 classes. The render bridge caps the longer raster side at 1,200 pixels, uses true page colours, composites transparency over white, and maps returned source-raster corners back into the same displayed, cropped and rotated page coordinates as the native glyphs. The inference session uses up to four CPU threads with at most one inference in progress.

| Name | Type and shape for one page | Meaning |
|---|---|---|
| `image` | `f32[1,3,800,800]` | RGB channel planes |
| `im_shape` | `f32[1,2]` | Resized height, width |
| `scale_factor` | `f32[1,2]` | Resized height divided by source height, then widths |
| `fetch_name_0` | `f32[300,10]` | Class, confidence and four absolute source-raster corners |
| `fetch_name_1` | `i32[1]` | Number of detections before score filtering |
| `fetch_name_2` | `i64[1,300]` | Original query for each detection, which can repeat under multiple labels |
| `fetch_name_3` | `f32[1,300,300]` | Relative-order logits in original query space |
| `fetch_name_4` | `f32[1,300,300]` | Direct-successor logits in original query space |
| `fetch_name_5` | `f32[1,5]` | Predicted roll, confidence, shear and two warp parameters |

The provider decodes the first two outputs and retains finite, convex detections at or above 0.5 confidence. Order and warp outputs are documented for future validation. A layout-level `Table` detection gives the region outline. Rows, columns, and cells require independent native or dedicated table evidence. The fixed graph, tensor sizes and one-page limit are part of the provider's resource bounds. [Upstream tensor and postprocess contract](https://github.com/PaddlePaddle/PaddleX/blob/3ea596013bb90ae001ee4aa706814559a3432e3e/paddlex/inference/models/object_detection/modeling/pp_doclayout_v4.py#L621).

## Fusion with native text

`PageText::layout_graph_with_vision` treats detections as evidence about native lines.

1. Each detection becomes a candidate region. Only finite, convex, consistently wound detections qualify. Body classes (`Text`, `Abstract`, `Reference`, `ReferenceContent`) are accepted from 0.5 confidence. Structural classes need 0.8: `Table`, `Content` (a contents list), `FigureTitle` (a caption), `ParagraphTitle`, `DocumentTitle`, `Header`, `Footer`, `Footnote`, `DisplayFormula` and `AsideText`. Pictures, charts, seals and formula numbers name no text region and are ignored.
2. Each native line is measured against every candidate whose box meets the line's. Up to 24 of the line's glyphs are sampled along it. The share of each glyph quad's area inside the candidate polygon is computed by convex clipping, not centre points. A candidate holds the line when it covers at least 0.8 of that area and scores, as coverage times confidence, 0.12 above the best candidate of another kind. An overlapping or unsure line is left to the native graph. Equal scores go to the earlier detection.
3. The graph is rebuilt over the same lines in the same order. A region ends wherever the holding candidate changes, except between body-text candidates and lines no candidate holds: the model often splits one paragraph into several boxes. A structural candidate gives its region its kind. A table candidate makes its lines a table region even when the lines show no cells. The selection then takes rows inside it (`PageText::table_rows`) even when the cells read like running text.

No line, glyph or reading-order position changes, so Copy, Find and highlights keep the native text and geometry. More than 300 detections, or more than 100,000 line × detection pairs, leave the native graph unchanged. So does evidence in which no structural region holds a line. `a_table_the_model_sees_selects_by_rows` covers the table case with simulated detections. `hostile_layout_evidence_keeps_every_native_line` covers malformed, conflicting and excessive detections.

Not used yet: the successor and relative-order logits, the warp parameters, and the model's own boundaries between body-text boxes. Using them would mean reordering native text from evidence nobody has validated on these documents.

## Measured compatibility

On Windows x86-64, AMD Ryzen 7 PRO 4750G and about 15.4 GiB physical RAM, the Rust release example loaded the model in 381 ms (including file read and SHA-256), then took 3,284 ms to render and detect page 0 on its first call. Seven warm render-and-detect calls took 3,101–4,986 ms with a median of 3,910 ms. The example's peak working set sampled via the Windows process counter was about 494 MiB. This is one synthetic document under ordinary workstation load. The model found the title (0.971 confidence) and proposed one text region (0.540) spanning both columns. This is direct evidence for retaining native column boundaries.

The unmodified V4 and V3 ONNX exports also ran with ONNX Runtime 1.32.0 CPU on a separately generated raster. V4 (ONNX opset 16 including `GridSample`, `Einsum`, `NonZero` and `EyeLike`) returned polygons and the six tensors above. V3 (opset 17) returned 300 detections with seven fields, a row count, and up to 48 MB of i32 masks for a single page. V4 was selected for the native provider because it exposes quadrilaterals directly, and the RTen version already present in the workspace executed that pinned graph. ONNX Runtime is independent compatibility evidence. No comparative selection accuracy claim is inferred from this smoke test. FP16, quantized variants, held-out accuracy and browser execution remain unmeasured.

The browser route would require a separately validated ORT Web worker and backend tests. WASM is broadly supported, while WebGPU availability and operator coverage depend on the browser and backend. Keep the 137 MB model, runtime allocations and resource contention in that decision. [ONNX Runtime Web provider support](https://onnxruntime.ai/docs/get-started/with-javascript/web.html).

### Hybrid arm on the mandatory fixtures

The same machine ran `selection_bench hybrid` over the eight fixture pages with the release build. Loading and checking the model took 325 ms. Rendering and detection took 795–1,393 ms a page, median about 805 ms, on a background thread. The pointer p95 over 192 moves a page was 0.145 ms or less, as no inference runs during a drag. All six checks pass, as they do without the model.

| Page | Detections | Region kinds, native graph | Region kinds, with evidence |
|---|---:|---|---|
| PDFBOX-1049 p3 | 71 | | Header, Heading |
| PDFBOX-1118 p1 | 25 | | Footer |
| PDFBOX-2000 p1 | 11 | | Heading, Title |
| PDFBOX-2000 p2 | 10 | | Heading |
| PDFBOX-2000 p3 | 9 | | Caption, Heading |
| PDFBOX-2043 p1 | 19 | | Caption, Footer, Table |
| PDFBOX-398 p1 | 42 | | Title |
| PDFBOX-980 p3 | 12 | Table | Caption, Header, Table |

These kinds come from the model and were not annotated independently. The table on PDFBOX-2043 changes how a drag inside it selects: by rows, even across cells that read like running text. None of the six checks measures that, so the model's contribution to selection accuracy on real documents remains unmeasured. Keep the model opt-in until an annotated set shows a gain.

## Model and dependency inventory

| Item | License | Revision or version | Use |
|---|---|---|---|
| [PaddlePaddle PP-DocLayoutV4 ONNX](https://huggingface.co/PaddlePaddle/PP-DocLayoutV4_onnx) | Apache-2.0 | `70eac53301e3c064b848e7c9ec89b30a6f8d65ff` | User-installed, verified FP32 export |
| [PaddlePaddle PP-DocLayoutV4 safetensors](https://huggingface.co/PaddlePaddle/PP-DocLayoutV4_safetensors) | Apache-2.0 | `129c3f7aa406953441d56d443ac6883733d69f24` | Publisher's alternative source, API lists 137,713,624 bytes and SHA-256 `93a2f6c7a0bdfe5c1d362d8494f042529fe62418967adeaa9126450a48cc38ee`; bytes unmeasured |
| [PaddlePaddle PP-DocLayoutV3 ONNX](https://huggingface.co/PaddlePaddle/PP-DocLayoutV3_onnx) | Apache-2.0 | `46bbdf188bb0a772c08aed74882ce7e51a8f1ea6` | Verified 130,502,049 bytes, SHA-256 `45bf71750b00739a41fc209f132eb104a4d6b5bb29483c9078164d8b87cf28ba`; comparison only |
| [PaddleX](https://github.com/PaddlePaddle/PaddleX) and [PaddleOCR](https://github.com/PaddlePaddle/PaddleOCR) | Apache-2.0 | PaddleX `3ea596013bb90ae001ee4aa706814559a3432e3e` for the export contract | Documentation and specification only |
| [RTen](https://crates.io/crates/rten), [rten-onnx](https://crates.io/crates/rten-onnx) | MIT OR Apache-2.0 | `0.26.0` | Existing workspace runtime, optional native inference |
| [sha2](https://crates.io/crates/sha2) | MIT OR Apache-2.0 | `0.11.1` in Cargo.lock | Existing workspace dependency, optional integrity checks |
| [ONNX Runtime](https://github.com/microsoft/onnxruntime/blob/main/LICENSE) | MIT | `1.32.0` for the CPU smoke | Independent evaluation |

See the [PaddleOCR layout model documentation](https://www.paddleocr.ai/main/en/version3.x/module_usage/layout_analysis.html) for the publisher's class and evaluation descriptions.
