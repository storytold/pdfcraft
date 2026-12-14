# Optional local layout and table analysis

PdfCraft reads the PDF’s glyphs, tags and ruling lines first. XY-Cut++ and the native layout graph determine reading order. If the page needs more evidence, PP-DocLayout-M can suggest regions. SLANet-plus can then supply a grid for a table. Text, hit positions, highlights and copy permissions always come from the PDF. Neither model performs OCR.

## Getting the two files

Both models are optional. Standard builds and wasm32 use native layout. A desktop build with `layout-model` reads local files on a background worker. It checks the byte length and SHA-256 of the bytes passed to RTen. Starting the viewer requires no network connection, Python installation or GPU.

| File | Bytes | SHA-256 |
| --- | ---: | --- |
| `layout-m.onnx` | 23,499,732 | `1cfed201150a3e292e69596e49f0f4deb0513a289db4f38e46c5a01a3941e1b4` |
| `slanet-plus.onnx` | 7,782,138 | `7790c0c13ce064782c9d22ebeb16b4da8216f83d3ba576da962c106ef58386da` |

Save the [published SLANet-plus export](https://huggingface.co/PaddlePaddle/SLANet_plus_onnx/resolve/7dbe640e127602bf506815e822c09758de73c482/inference.onnx) as `slanet-plus.onnx`.

The [PP-DocLayout-M release](https://huggingface.co/PaddlePaddle/PP-DocLayout-M/tree/7dbfcce3154a55776dc71ca026a4a2a8388dad8d) supplies Paddle weights. To reproduce the ONNX file, save [inference.json](https://huggingface.co/PaddlePaddle/PP-DocLayout-M/resolve/7dbfcce3154a55776dc71ca026a4a2a8388dad8d/inference.json) and [inference.pdiparams](https://huggingface.co/PaddlePaddle/PP-DocLayout-M/resolve/7dbfcce3154a55776dc71ca026a4a2a8388dad8d/inference.pdiparams) in an empty directory. Their SHA-256 digests are `5b2ec6d403904d40b21ba261ad6d1a41e12e3fab256d075c1c7362d4742a8fb7` and `f374bb0269d91ab2eed393a5a2da6d73d98896ac5eeae4f9f585eba19bcbba74`, respectively. Run the following in that directory in a fresh Python 3.11 environment. This conversion was reproduced on Windows x64. Check the resulting hash before using another platform or toolchain.

```sh
python -m pip install "setuptools<81" packaging pyyaml numpy==1.26.4 paddlepaddle==3.1.0 paddle2onnx==2.0.2rc3 onnx==1.17.0 onnxoptimizer==0.3.13
paddle2onnx --model_dir . --model_filename inference.json --params_filename inference.pdiparams --save_file layout-m.onnx --opset_version 17 --optimize_tool None
```

## Running the viewer

Set the paths for the current process. Leave `PDFCRAFT_TABLE_MODEL` unset for region detection alone. A path to an earlier V4 or Table Transformer export will fail verification.

```powershell
$env:PDFCRAFT_LAYOUT_MODEL = 'C:/models/layout-m.onnx'
$env:PDFCRAFT_TABLE_MODEL = 'C:/models/slanet-plus.onnx'
cargo run --release --locked -p pdfcraft --features layout-model
```

To time layout detection with an in-memory two-column page, run the following command. Replace `--synthetic` with a local PDF path to use its zero-based page index and repeat count.

```sh
cargo run --release --locked -p pdfcraft-render --features layout-model --example layout_model -- /path/to/layout-m.onnx --synthetic 0 8
```

## Scheduling and model contracts

A page of plain horizontal text with one flow can skip the detector. A page consisting of addressed native tables and their captions can skip it too. Multiple flows, uncertain tables, contents regions, turned lines and large gaps are reasons to try detection. The viewer keeps native layout if inference fails, glyph geometry changes, or promotion would damage reading order or a native table. Cache entries contain regions and grids, keyed by document digest, page, render settings and model revisions. The cache format changed to version 3.

- PP-DocLayout-M uses a 640 × 640 bicubic RGB resize and ImageNet normalization. The exported graph consumes `image` and `scale_factor` and returns detections in source raster pixels. The provider keeps finite boxes with confidence at least 0.5. Structural roles need 0.8. The 23 labels follow the publisher’s [inference configuration](https://huggingface.co/PaddlePaddle/PP-DocLayout-M/blob/7dbfcce3154a55776dc71ca026a4a2a8388dad8d/inference.yml).
- SLANet-plus gets at most eight crops per page. The first pass includes five points of margin. If no grid is decoded, the region gets one more attempt without that margin when budget remains after the first pass. Each crop is rendered with a 488-pixel long side, normalized in BGR order and padded with zeros. The [token dictionary](https://huggingface.co/PaddlePaddle/SLANet_plus_onnx/blob/7dbe640e127602bf506815e822c09758de73c482/inference.yml) describes rows, headers and merged cells. Only opening cell tokens supply quadrilaterals. Median edge positions give the interior boundaries. Incomplete grids, overlapping spans and invalid dimensions cannot replace the native grid.
- RTen runs one inference at a time per model on up to four CPU threads. The [selection benchmark](text-selection-benchmark.md) describes the checks and historical comparison runs.

## Model and dependency inventory

| Item | License | Revision or version | Use |
|---|---|---|---|
| [PP-DocLayout-M](https://huggingface.co/PaddlePaddle/PP-DocLayout-M) | Apache-2.0 | `7dbfcce3154a55776dc71ca026a4a2a8388dad8d` | User-supplied FP32 conversion |
| [SLANet-plus](https://huggingface.co/PaddlePaddle/SLANet_plus_onnx) | Apache-2.0 | `7dbe640e127602bf506815e822c09758de73c482` | User-supplied FP32 export |
| [RTen](https://crates.io/crates/rten), [rten-onnx](https://crates.io/crates/rten-onnx) | MIT OR Apache-2.0 | `0.26.0` | Existing workspace runtime, optional native inference |
| [icu_segmenter](https://crates.io/crates/icu_segmenter) | Unicode-3.0 | `2.3.0` in Cargo.lock | Existing workspace dependency, word boundaries for double-click on native targets |
| [sha2](https://crates.io/crates/sha2) | MIT OR Apache-2.0 | `0.11.1` in Cargo.lock | Existing workspace dependency, optional integrity checks |
| [ONNX Runtime](https://github.com/microsoft/onnxruntime/blob/main/LICENSE) | MIT | `1.32.0` for the CPU smoke | Independent evaluation |

See the [PaddleOCR layout model documentation](https://www.paddleocr.ai/main/en/version3.x/module_usage/layout_analysis.html) for the publisher's class and evaluation descriptions.
