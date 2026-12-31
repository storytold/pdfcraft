# PdfCraft Android — Offline AI Evaluation

**Task:** PC-001  
**Baseline Audited:** `android-port` @ `8cd630a77f63afe150b1f53cf07d1d942758f4c6`  
**Product Constraint:** **100% offline on-device AI.** Zero cloud API calls, zero telemetry, Play Store & F-Droid compatible.

---

## 1. Current AI / ML Code Inventory

The repository currently contains **no** generative AI, LLM, embedding, summarization, Q&A, translation, or speech-to-text inference code.

| Component | Current Code | Status | Evidence |
| :--- | :--- | :--- | :--- |
| **OCR (Text Detection & Recognition)** | `crates/ocr` (`ocrs 0.13.1`, `rten 0.26.0`), wired via `Engine.kt:48-63` (`PDFCRAFT_MODELS` env var) and `ocr_status`/`ocr_recognize` (`AppViewModel.kt:1097-1104`) | **Code Present / Models Missing** | `assets/models/` does **not** exist in repo; `OcrModels` (`app/build.gradle.kts:223-237`) silently skips copying; runtime reports OCR unavailable. |
| **Read Aloud (TTS)** | Android platform `android.speech.tts.TextToSpeech` (`ReadAloud.kt:149-372`) + `ReadAloudService.kt` | **Partial** (not ML bundled; uses OS voices; missing `POST_NOTIFICATIONS`) | Depends on user's installed system TTS engine (works offline when OS voice packs are installed). |
| **Local LLM / Summarization / Document Q&A** | None | **Missing** | No crates, bindings, UI, or model manager found. |
| **Local Embeddings / Semantic Search** | None | **Missing** | Only lexical `find_in_page` exists (`lib.rs:847`). |
| **Local Speech-to-Text (Voice Note Transcription)** | None | **Missing** | `VoiceRecorder.kt` records raw PCM WAV only. |

---

## 2. Offline Inference Runtime Candidates (Android)

| Runtime | Primary Use Cases | License | APK Native Overhead (per ABI / AAR) | Hardware Acceleration | F-Droid Feasibility | Integration Fit |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **`rten` (already in repo)** | OCR (`ocrs`), small embeddings, classifiers, layout detection | **MIT / Apache-2.0** | **~1–3 MB** (already linked!) | Pure Rust CPU (SIMD) | **Excellent** (pure Rust, already builds in repo) | **Best** for lightweight non-LLM tasks & embeddings |
| **`llama.cpp` (`ggml`)** | Quantized local LLMs (GGUF: 0.5B–4B Q4_K_M), summarization, Q&A, rewrite, extraction | **MIT** | **~5–15 MB** (`arm64-v8a` stripped) | CPU (NEON/dotprod/i8mm), optional Vulkan/OpenCL | **Excellent** (MIT, C/C++ NDK source build; zero proprietary blobs) | **Recommended** for offline LLM inference |
| **Hugging Face `candle`** | Rust-native LLMs, Whisper, BERT embeddings | **MIT / Apache-2.0** | **~4–12 MB** | CPU (NEON), optional experimental backends | **Excellent** (pure Rust via Cargo) | Good long-term Rust option; less mature mobile LLM quantization/speed than `llama.cpp` |
| **Google `LiteRT` / `LiteRT-LM`** | Multimodal & mobile-tuned SLMs (e.g., Gemma) | **Apache-2.0** | **~15–30+ MB** | CPU (XNNPACK), GPU, optional vendor NPU delegates | **Moderate–Hard** (source build heavy; proprietary NPU delegate `.so` blobs excluded on F-Droid) | Stronger for Play-only builds than F-Droid |
| **Meta `ExecuTorch`** | PyTorch mobile models / Llama | **BSD-3-Clause** | **~20–40+ MB** (XNNPACK + operators) | CPU (XNNPACK), optional QNN/MediaTek NPUs | **Moderate–Hard** (large CMake graph; vendor NPU blobs non-free) | Overweight for current scope |
| **ONNX Runtime GenAI** | Broad ONNX transformer support | **MIT** | **~25–50+ MB** | CPU, optional NNAPI/QNN | **Moderate** (heavy build from source; QNN proprietary) | Too large unless unifying with `sherpa-onnx` |
| **`whisper.cpp` / `sherpa-onnx`** | Offline voice-note transcription (STT) & optional neural TTS (Piper) | **MIT** (`whisper.cpp`) / **Apache-2.0** (`sherpa-onnx`) | **~2–8 MB** (`whisper.cpp`) / **~15–40 MB** (`sherpa-onnx`) | CPU (NEON) | **Excellent** (`whisper.cpp` minimal; `sherpa-onnx` documents reproducible F-Droid builds) | **Recommended (`whisper.cpp`)** if adding voice-comment transcription |

---

## 3. Recommended Local AI Stack

1. **Keep `rten` + `ocrs`** (already integrated) for offline OCR — commit or cleanly distribute the ~12 MB CC-BY-SA-4.0 `.rten` pair (`fetch-models.sh`) so Scan & OCR works offline immediately.
2. **Add `rten` / ONNX small embedding model** (e.g., quantized MiniLM/BGE-small, ~25–45 MB, Apache-2.0/MIT) for **offline semantic search & document chunk retrieval (RAG)** stored in a local encrypted/app-private vector index (e.g., flat cosine index or SQLite-free binary index inside Rust).
3. **Add `llama.cpp` as an optional native module / feature-gated backend** (`libpdfcraft_llm.so`, MIT, compiled via NDK with NEON/dotprod) for quantized **GGUF** small language models (1B–3B Q4_K_M, ~0.7–2.2 GB).
4. **Optional Phase 2+:** `whisper.cpp` (MIT, ~2–8 MB) for offline transcription of voice comments (`VoiceRecorder.kt`).
5. **Hardware & Memory Tiering (Android 12+ / API 31+):**
   - Detect RAM (`ActivityManager.MemoryInfo`), CPU ISA (`arm64-v8a` dotprod/i8mm), free storage, and thermal headroom before loading a model.
   - Recommend disabling LLM features on `< 6 GB` RAM devices or capping at `0.5B–1.5B` quantized models (`Q4_K_M`), reserving `3B–4B` for `8–12 GB+` phones/tablets.
   - Run inference in a dedicated low-priority worker (or separate Android process `:ai`) so an OOM kill during inference **never** crashes the open PDF viewer or loses unsaved annotations.

---

## 4. Manual Model Import & Distribution Architecture (F-Droid & Play Safe)

Large models (hundreds of MB to GB) must **never** be bundled inside the core APK (Play Store / F-Droid size limits and license churn).

**Core Principles:**
- **Zero automatic/silent downloads:** App works cleanly without `INTERNET` permission in the base F-Droid build!
- **Manual User Model Import (works completely offline):**
  1. User downloads any compatible `.gguf` (LLM), `.rten` (OCR), or `.bin` (Whisper) model externally and selects it via **Android SAF (`OPEN_DOCUMENT`)**.
  2. PdfCraft streams the file into `filesDir/models/<category>/` with atomic `.part` → rename, computing **SHA-256** and validating file magic/header (`GGUF`, `RTEN`) plus size cap and free disk space check (require `>= 2×` model size headroom during copy).
  3. **Untrusted model safety:** Restrict loaders strictly to safe tensor/GGUF formats (never Python `pickle`); reject unknown architectures, absurd tensor counts, or oversized metadata allocations before mapping into memory.
  4. Record user-supplied metadata (`name`, `sha256`, `sizeBytes`, `licenseNote`, `contextLimit`, `importedAt`) in an atomic JSON registry (`models.json`).
  5. Allow one-tap **verify**, **unload from RAM**, and **delete** from Settings ▸ Offline AI Models.
- **Optional Companion Catalog (No mandatory network):** Provide a static offline **Model Compatibility Guide** (list of recommended open-license models like Qwen/Llama/Gemma/SmolLM/Mistral with exact SHA-256s, licenses, RAM requirements, and links users can open in their browser if they choose). Note that Play Store/F-Droid builds keep `INTERNET` disabled by default.

---

## 5. Risks & Mitigations

| Risk | Mitigation |
| :--- | :--- |
| **OOM crash kills open PDF session** | Isolate LLM/STT inference in an `:ai` service process; auto-unload on `onTrimMemory`. |
| **Model licensing traps** (e.g., restricted commercial/custom weights) | Do **not** bundle LLM weights in APK; display license warnings and require explicit user import for non-permissive weights. Keep OCR models under verified CC-BY-SA-4.0 with full notice text. |
| **Thermal throttling / battery drain** | Token cap, thread limit (`min(4, bigCores)`), foreground cancellation button, and thermal status listener (`PowerManager.addThermalStatusListener`, API 29+). |
| **Prompt injection from untrusted PDFs** | Frame extracted PDF text strictly as untrusted data; **never** give the offline LLM tool-execution access to file writes, link opening, or signing actions without explicit user confirmation. |
| **32-bit `armeabi-v7a` limitations** | Restrict local LLM inference to `arm64-v8a` (64-bit address space required for `mmap` of 1–3 GB GGUF models). |
