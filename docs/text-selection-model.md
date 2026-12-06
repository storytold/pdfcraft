# Optional page layout model

The native `pdfcraft-render/layout-model` feature makes PaddlePaddle PP-DocLayoutV4 available to background page analysis. The Rust provider renders no text of its own. It returns labelled quadrilaterals and confidences that can inform layout classification while text, hit positions, selection geometry and permission checks come from the PDF.

## Install and verify

Download [the pinned inference.onnx](https://huggingface.co/PaddlePaddle/PP-DocLayoutV4_onnx/resolve/70eac53301e3c064b848e7c9ec89b30a6f8d65ff/inference.onnx) to a local path. The file is 136,864,450 bytes. Verify SHA-256 `88729081d05408c7435a0c8766dc62f03d655767cca220bae00742e7a0cdf49a`. The loader checks both size and checksum before parsing the exact checked bytes. The release identity comes from the [publisher's revision and LFS metadata](https://huggingface.co/api/models/PaddlePaddle/PP-DocLayoutV4_onnx/revision/70eac53301e3c064b848e7c9ec89b30a6f8d65ff?blobs=true).

```sh
cargo run --release --locked -p pdfcraft-render --features layout-model --example layout_model -- /path/to/inference.onnx --synthetic 0 8
```

The sample generates a one-page two-column PDF in memory. To check a local document, replace `--synthetic` with its path and give a zero-based page index. The final argument is the number of repeated measurements.

The model is user-supplied and runs on a background worker. To enable it in the desktop app, compile with the app feature and set the local ONNX path before launch.

```powershell
$env:PDFCRAFT_LAYOUT_MODEL = 'C:/models/inference.onnx'
cargo run --release --locked -p pdfcraft --features layout-model
```

One process-wide session is reused across visible pages. The viewer starts with native layout and keeps it when model loading, inference or fusion fails, or when the hybrid graph would lose a native table. Standard and wasm32 builds retain the native path. Model initialization and inference have no network calls.

The queue analyzes a page only when its native layout leaves a question the model can answer: several flows, a table or contents region, a turned line, or a line with a gap of 1.8 line heights or more. Finished analyses are cached in the per-user `Layout` cache folder (`%LOCALAPPDATA%\PdfCraft\Layout` on Windows), keyed by SHA-256 of the document bytes, the page, the drawing settings and the model revisions. The entries hold region geometry, reading-order edges and table grids, never text.

## Optional table structure model

A second, optional model reads each table region PP-DocLayoutV4 finds at confidence 0.8 or more. It is the Table Transformer v1.1 structure checkpoint (`microsoft/table-transformer-structure-recognition-v1.1-all`, MIT) in its published ONNX conversion. Download [onnx/model.onnx at revision 76c3afa1](https://huggingface.co/Xenova/table-transformer-structure-recognition-v1.1-all/resolve/76c3afa174a0f36bafa9438934f57dcdb6e486a5/onnx/model.onnx), 115,819,060 bytes, SHA-256 `72cc56f6db91132df16fb7f99b2b7033a287948d6c5656ecbbec195db0caad03`, and set its path before launch.

```powershell
$env:PDFCRAFT_TABLE_MODEL = 'C:/models/table-structure.onnx'
```

| Name | Type and shape | Meaning |
|---|---|---|
| `pixel_values` | `f32[1,3,H,W]`, longer side 800 | RGB scaled to [0, 1], normalized with mean (0.485, 0.456, 0.406) and deviation (0.229, 0.224, 0.225) |
| `logits` | `f32[1,125,7]` | Table, column, row, column header, projected row header, spanning cell, no object |
| `pred_boxes` | `f32[1,125,4]` | Centre x, centre y, width, height as fractions of the crop |

The renderer crops the region with a 5-point margin and renders it straight at the input size, so no resampling step is needed. Objects at softmax confidence 0.5 or more are kept. Rows and columns become a partition, overlapping duplicates dropped, boundaries at the middle of each gap. Spanning cells and projected row headers snap to the rows and columns they cover by half or more, and a column header marks its rows. The glyphs are placed by `text/ruled.rs` as for a ruled grid, one word at a time.

On random inputs the fp32 graph matched the PyTorch checkpoint within 3·10⁻⁵ in probability and 1.4·10⁻⁵ in box coordinates under ONNX Runtime 1.32.0. RTen took 148 ms for one crop, ONNX Runtime 115–141 ms. The published dynamic INT8 variant (30 MB) differed by up to 0.16 in class probability and 0.40 in box coordinates and ran slower on this CPU, 188–220 ms. The FP16 variant halves the file but runs no faster on CPU. Only the fp32 graph is accepted.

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

RTen reads all six tensors. Its ONNX loader represents the query IDs as i32 values. The provider keeps the strongest finite convex detection per query at confidence 0.5 or greater, then decodes D²RO in the original query space. It builds direct-successor edges from positive logits, removes the weakest edge of each detected cycle, and ranks the weak components and their topological choices with the relative logits. Deformation values are recorded for diagnostics. [D²RO decoding specification](https://arxiv.org/html/2612.04209v1)

## Fusion with native text

`PageRenderer::selection_page` combines native structure tags with model evidence. Confident polygons can assign glyphs to semantic zones before baseline joining. Quad overlap and a margin over competing candidates reduce ambiguous assignment. Native lanes remain separate, and D²RO can reorder fragments only where a complete confident chain exists inside one lane. Native table structure can supply cells and spans. A model table polygon contributes region membership.

The later graph stage also has a line-level assignment using sampled native glyph quads. This path supplies role and region evidence when early fusion cannot reliably distinguish multiple zones. The harness records a late-fusion-only comparison alongside viewer processing.

## Measured compatibility

With identical 800 × 800 RGB inputs on a fixed 18-image subset, RTen and ONNX Runtime 1.32.0 agreed on all 280 retained detections. The maximum quad difference was 0.000396 px. Against the official Transformers 5.24.1 postprocessor using the ONNX relative and successor tensors, all 3,218 comparable rank pairs agreed. The check used query IDs to compare ranks and matched actual geometry separately. [Official postprocessor interface](https://huggingface.co/docs/transformers/v5.24.1/en/model_doc/pp_doclayout_v4)

On the original magazine, two Windows release runs took 236–465 ms to read, verify and initialize the model. In the guarded run, median analysis including rasterization, inference and D²RO was 1,103 ms per page (p95 1,405 ms). Median RTen inference was 1,045 ms and D²RO decoding was 0.031 ms. Peak process working set measured in a separate run of the same benchmark was 529 MiB with the model and 22 MiB for native. [Benchmark scope and results](text-selection-benchmark.md)

CPU inference uses the pinned FP32 export. An ONNX Runtime dynamic INT8 trial targeting constant-weight MatMul/Gemm left the operator inventory unchanged and produced a slightly larger file. It supplied no quantized-kernel result. FP16, GPU execution and browser inference remain unmeasured.

## Model and dependency inventory

| Item | License | Revision or version | Use |
|---|---|---|---|
| [PaddlePaddle PP-DocLayoutV4 ONNX](https://huggingface.co/PaddlePaddle/PP-DocLayoutV4_onnx) | Apache-2.0 | `70eac53301e3c064b848e7c9ec89b30a6f8d65ff` | User-installed, verified FP32 export |
| [PaddlePaddle PP-DocLayoutV4 safetensors](https://huggingface.co/PaddlePaddle/PP-DocLayoutV4_safetensors) | Apache-2.0 | `129c3f7aa406953441d56d443ac6883733d69f24` | Publisher's alternative source, API lists 137,713,624 bytes and SHA-256 `93a2f6c7a0bdfe5c1d362d8494f042529fe62418967adeaa9126450a48cc38ee`; bytes unmeasured |
| [PaddlePaddle PP-DocLayoutV3 ONNX](https://huggingface.co/PaddlePaddle/PP-DocLayoutV3_onnx) | Apache-2.0 | `46bbdf188bb0a772c08aed74882ce7e51a8f1ea6` | Verified 130,502,049 bytes, SHA-256 `45bf71750b00739a41fc209f132eb104a4d6b5bb29483c9078164d8b87cf28ba`; comparison only |
| [PaddleX](https://github.com/PaddlePaddle/PaddleX) and [PaddleOCR](https://github.com/PaddlePaddle/PaddleOCR) | Apache-2.0 | PaddleX `3ea596013bb90ae001ee4aa706814559a3432e3e` for the export contract | Documentation and specification only |
| [Table Transformer v1.1 structure weights](https://huggingface.co/microsoft/table-transformer-structure-recognition-v1.1-all) | MIT | `7587a7ef111d9dcbf8ac695f1376ab7014340a0c` | Source of the optional table model |
| [Table Transformer ONNX conversion](https://huggingface.co/Xenova/table-transformer-structure-recognition-v1.1-all) | Conversion of the MIT weights | `76c3afa174a0f36bafa9438934f57dcdb6e486a5` | User-installed, verified fp32 graph |
| [TableFormer V2](https://huggingface.co/docling-project/TableFormerV2) | Apache-2.0 | `e41ba5da7ef69004f4b329168791c2987abf917c` | Preview release, not evaluated |
| [RTen](https://crates.io/crates/rten), [rten-onnx](https://crates.io/crates/rten-onnx) | MIT OR Apache-2.0 | `0.26.0` | Existing workspace runtime, optional native inference |
| [icu_segmenter](https://crates.io/crates/icu_segmenter) | Unicode-3.0 | `2.3.0` in Cargo.lock | Existing workspace dependency, word boundaries for double-click on native targets |
| [sha2](https://crates.io/crates/sha2) | MIT OR Apache-2.0 | `0.11.1` in Cargo.lock | Existing workspace dependency, optional integrity checks |
| [ONNX Runtime](https://github.com/microsoft/onnxruntime/blob/main/LICENSE) | MIT | `1.32.0` for the CPU smoke | Independent evaluation |

See the [PaddleOCR layout model documentation](https://www.paddleocr.ai/main/en/version3.x/module_usage/layout_analysis.html) for the publisher's class and evaluation descriptions.
