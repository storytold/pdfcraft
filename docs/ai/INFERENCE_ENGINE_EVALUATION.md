# PC-021: On-Device Inference Engine Evaluation

**Date:** 2027-01-02  
**Scope:** Android 12+ (`minSdk = 31`), `arm64-v8a` primary target, open-source Play Store + F-Droid distribution.  
**Verification basis:** Official repository documentation and license files checked via web research (`search_web`) + upstream repo baseline (`docs/audit/OFFLINE_AI_EVALUATION.md`). **No native Android benchmarks were executed in this sandbox.**

---

## 1. Candidate Comparison Matrix

| Engine & Official Repo | License | Formats | Android `arm64-v8a` | CPU / GPU / NPU | Approx Native Binary Overhead | Quantization | Maintenance & F-Droid Feasibility | Commercial Use |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`llama.cpp` (`ggml-org/llama.cpp`)** | **MIT** | **GGUF** (v2/v3) | Mature NDK + CMake | CPU (NEON, dotprod, i8mm, **Arm KleidiAI** SVE2/SME2), **Vulkan**, **OpenCL** (Adreno) | ~5–15 MB stripped | `Q2_K`–`Q8_0`, `IQ4_XS`, `F16`, `BF16` (`Q4_K_M` sweet spot) | **Very high; F-Droid: Excellent** (pure MIT C/C++ source build, zero proprietary blobs) | Unrestricted |
| **`ONNX Runtime` / `onnxruntime-genai` (`microsoft/onnxruntime-genai`)** | **MIT** | ONNX | Supported (`.aar` / CMake) | CPU, WebGPU/Vulkan, QNN (Snapdragon Hexagon/Adreno via proprietary Qualcomm libs) | ~25–50+ MB | INT4 / INT8 / FP16 | **High; F-Droid: Moderate** (heavy build from source; QNN binaries non-free) | Unrestricted |
| **`LiteRT` / `LiteRT-LM` (`google-ai-edge/LiteRT-LM`)** | Apache-2.0 (verify bundled `THIRD_PARTY_NOTICE.txt` per release) | `.tflite` / `.litertlm` | Official Maven `.aar` | CPU (XNNPACK), GPU, vendor NPU delegates | ~15–30+ MB | INT4 / INT8 / mixed | **High; F-Droid: Hard** (proprietary NPU delegate `.so` blobs excluded; SBOM/third-party notice audits raised on GitHub) | Permissive core; audit AAR notices |
| **`MediaPipe LLM Inference` (`google-ai-edge/mediapipe`)** | Apache-2.0 | `.task` / `.bin` | Legacy Android | CPU / GPU | ~20–40 MB | INT4 / INT8 | **Maintenance-only (deprecated)** — Google directs migrations to `LiteRT-LM` | Permissive core |
| **`ExecuTorch` (`pytorch/executorch`)** | **BSD-3-Clause** | `.pte` | Supported (`.aar` / CMake) | CPU (XNNPACK), Vulkan, QNN / MediaTek NPU | ~20–40+ MB | INT4 / INT8 | **High; F-Droid: Moderate–Hard** (large CMake graph; vendor NPU SDKs non-free) | Unrestricted |
| **`MLC LLM` (`mlc-ai/mlc-llm`)** | **Apache-2.0** | Compiled TVM libs + weights | Supported (TVM runtime) | GPU (OpenCL/Vulkan), CPU | ~20–35 MB + per-model compiled `.so` | INT4 / INT3 | **Active; F-Droid: Hard** (models require TVM compilation pipeline; arbitrary precompiled `.so` violates safety policy!) | Unrestricted |
| **`rten` (already in upstream `crates/ocr`)** | **MIT OR Apache-2.0** | `.rten` | Pure Rust (already builds!) | Pure Rust CPU (SIMD) | **~1–3 MB** (already linked) | FP32 / INT8 (limited LLM quant) | **Active; F-Droid: Excellent** | Unrestricted |
| **Hugging Face `candle` (`huggingface/candle`)** | **MIT OR Apache-2.0** | Safetensors, GGUF | Pure Rust via Cargo | CPU (NEON) | ~4–12 MB | Partial GGUF/Q4 | **Active; F-Droid: Excellent** (less mature mobile kernel speed & KleidiAI/Vulkan support than `llama.cpp`) | Unrestricted |

---

## 2. Detailed Trade-Off Analysis

### Why `llama.cpp` Is the Primary LLM Engine
1. **Unmatched model ecosystem for manual user import:** Virtually every open-weight small language model (`Qwen3`, `Phi-4-mini`, `SmolLM2`, `Llama 3.2`, `Gemma 3`) ships verified **GGUF** `Q4_K_M` quantizations directly from Hugging Face — users can import **one single file** via Android SAF without compiling TVM `.so` libraries (unlike MLC LLM) or converting graphs per SoC (unlike QNN/LiteRT NPU artifacts).
2. **Safety rule alignment:** MLC LLM's compiled model `.so` approach would require executing imported native code — explicitly prohibited by PdfCraft constraint #14 (*"Never execute arbitrary imported files"*). GGUF is pure declarative tensor/metadata data parsed safely with bounds checks.
3. **F-Droid & reproducible builds:** MIT-licensed C/C++ built directly from pinned source via NDK `29.0.14206865` with zero proprietary SDK blobs.
4. **Progressive acceleration path:** Ships stable **CPU (NEON + dotprod + i8mm + Arm KleidiAI)** baseline on every Android 12+ `arm64-v8a` device, with **opt-in benchmarked Vulkan / OpenCL (Adreno)** toggles once device driver stability is verified.
5. **Dual-duty embeddings option:** `llama.cpp` natively supports embedding-mode GGUF models (e.g., `nomic-embed-text-v1.5`, `bge-small-en-v1.5`) — avoiding shipping a second giant runtime!

### Role of `rten` (Already in Repo) & Optional `ONNX Runtime`
- **Keep `rten`** in upstream `crates/ocr` for OCR (`ocrs`) and lightweight CPU encoders/classifiers where pure Rust builds cleanly with ~1–3 MB overhead.
- **Defer `ONNX Runtime GenAI` / `ExecuTorch` / `LiteRT-LM`:** Do not link multiple 20–50 MB inference runtimes into the base APK. Keep `AIInferenceEngine` abstracted so an optional `play`-flavor `LiteRT-LM` or `QNN` backend can be evaluated later if Play-only NPU acceleration justifies maintaining two build flavors.
- **Reject `MediaPipe LLM Inference`:** Officially in maintenance-only mode; superseded by `LiteRT-LM`.
- **Reject `MLC LLM` for user-imported models:** Requires per-model compiled `.so` execution, conflicting with untrusted-import safety rules.

### OCR Integration Note (Reusing `PC-020`)
- Keep OCR decoupled behind `OcrEngine`: `Tesseract 5` (`tessdata_fast`, Apache-2.0, recommended in `docs/audit/OCR_ENGINE_EVALUATION.md`) or upstream `ocrs`/`rten`. Do **not** pull LLM engines into OCR paths; feed extracted text + confidence scores into `AIDocumentProcessor`.

### Local Vector Indexing Evaluation
See `docs/ai/LOCAL_RAG_ARCHITECTURE.md` for full matrix (`sqlite-vec` MIT/Apache-2.0 vs `USearch` Apache-2.0 vs pure-Kotlin/Rust flat quantized index).

---

## 3. Verified Repository & License Register

| Component | Official Source | License | F-Droid Safe? |
| :--- | :--- | :--- | :---: |
| `llama.cpp` / `ggml` | `https://github.com/ggml-org/llama.cpp` | MIT | Yes |
| `onnxruntime-genai` | `https://github.com/microsoft/onnxruntime-genai` | MIT | Moderate (CPU only) |
| `LiteRT-LM` | `https://github.com/google-ai-edge/LiteRT-LM` | Apache-2.0 (+ verify AAR `THIRD_PARTY_NOTICE.txt`) | No for proprietary NPU delegates |
| `MediaPipe` | `https://github.com/google-ai-edge/mediapipe` | Apache-2.0 (LLM API maintenance-only) | N/A (not selected) |
| `ExecuTorch` | `https://github.com/pytorch/executorch` | BSD-3-Clause | Moderate (CPU/XNNPACK only) |
| `MLC LLM` | `https://github.com/mlc-ai/mlc-llm` | Apache-2.0 | No (requires compiled model `.so`) |
| `sqlite-vec` | `https://github.com/asg017/sqlite-vec` | MIT OR Apache-2.0 | Yes |
| `USearch` | `https://github.com/unum-cloud/usearch` | Apache-2.0 | Yes |
| `Tesseract 5` (`tessdata_fast`) | `https://github.com/tesseract-ocr/tesseract` | Apache-2.0 | Yes |

---

## 4. Formal Recommendation (Pending User Approval Before PC-022)

1. **Primary LLM & Optional Embedding Engine:** **`llama.cpp` (`ggml-org/llama.cpp`, MIT)** compiled as an isolated optional module (`libpdfcraft_llm.so`) inside `:ai` process, `arm64-v8a` only, CPU NEON/dotprod/i8mm/KleidiAI default, Vulkan/OpenCL behind experimental opt-in benchmark flag.
2. **Lightweight Non-LLM / OCR Companion:** Keep upstream **`rten`** (MIT/Apache-2.0) for `ocrs` / tiny classifiers; adopt **`Tesseract 5`** (`tessdata_fast`, Apache-2.0) for full multi-script OCR (`eng`/`hin`/`guj` per `PC-020`).
3. **Vector Index (PC-023):** **`sqlite-vec`** (MIT/Apache-2.0, pure C, prebuilt/source-buildable for Android `arm64-v8a`) paired with SQLite FTS5 for hybrid lexical + semantic search inside Room/app-private DB (with pure-Kotlin/Rust flat cosine fallback for `< 5,000` chunks).
4. **No Safetensors runtime in v1:** Safetensors requires Python/HuggingFace conversion or `candle` kernels; users should import pre-quantized `.gguf` files (note: document conversion guidance offline without running conversions on-device).
