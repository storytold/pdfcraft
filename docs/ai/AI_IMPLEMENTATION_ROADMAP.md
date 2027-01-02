# PC-021: On-Device AI Implementation Roadmap & Verification Report

**Current Milestone:** `PC-021` (Research, architecture, and engine selection — **design only**).  
**Gate rule:** Do **not** begin `PC-022` production implementation until this architecture and engine selection are reviewed and approved by the project owner.

---

## 1. Phased Delivery Plan

### Phase 5.1 — `PC-021`: Research, Architecture & Engine Selection *(Current — Complete, Awaiting Approval)*
- Repository baseline audit (real workspace vs upstream `android-port`).
- Official repo/license/compatibility verification (`llama.cpp`, `onnxruntime-genai`, `LiteRT-LM`, `MediaPipe` deprecated, `ExecuTorch`, `MLC LLM`, `rten`, `candle`, `sqlite-vec`, `USearch`).
- Model & license compatibility matrix (`Qwen3`, `Qwen2.5`, `Llama 3.2`, `Gemma 3`, `Phi-4-mini`, `SmolLM2`, embeddings, rerankers).
- Full 10-document `docs/ai/` design suite.

### Phase 5.2 — `PC-022`: Manual Model Import, Validation & Lifecycle Management *(Blocked Pending Approval)*
Internal tasks:
1. **`PC-022a`:** Create `:core:ai-contract` (pure Kotlin interfaces/DTOs) & `:core:ai-models` (`AIModelImporter`, `AIModelValidator` GGUF v2/v3 bounded parser, `AIModelRegistry` Room + atomic JSON).
2. **`PC-022b`:** Add `AIResourceMonitor` (RAM, CPU ISA `dotprod`/`i8mm`, thermal, battery, storage) and inference profile evaluator (`Low-resource` / `Balanced` / `Performance`) with full unit tests.
3. **`PC-022c`:** Build Material 3 Expressive **Model Manager** screen (SAF import, progress/cancel, SHA-256 verification, suitability badges, activate/unload/delete, offline compatibility catalog).
4. **`PC-022d`:** Compile optional `:core:ai-runtime` (`llama.cpp` MIT via NDK `29.0.14206865`, `arm64-v8a`, 16 KB aligned) behind `:ai` isolated service process + smoke load/unload probe + crash/OOM recovery test.
5. **`PC-022e`:** Run independent PC-022 security & adversarial tests (truncated/hostile GGUF, pickle rejection, path traversal, cancel/crash recovery, zero `INTERNET` check).

### Phase 5.3 — `PC-023`: Local AI Assistant, Document Intelligence & RAG *(Blocked Pending PC-022)*
Internal tasks:
1. **`PC-023a`:** Implement `AIDocumentProcessor` consuming existing adapters (PDF, DOCX, XLSX, PPTX, `PC-020` OCR, `PC-018` formats) + structure-aware chunker & deduplicator.
2. **`PC-023b`:** Integrate `AIEmbeddingEngine` + hybrid `sqlite-vec` / FTS5 `AIRetrievalEngine` (with flat INT8 cosine fallback) + `WorkManager` background indexing & SHA-256 invalidation.
3. **`PC-023c`:** Build `AIOrchestrator`, `AIPromptManager` (untrusted-data framing), `AIContextManager` (token budgeting), `AITokenStreamer`, `AIPrivacyManager` (log redaction & doc isolation), and `[S#]` citation verifier + abstention rule.
4. **`PC-023d`:** Build Material 3 Expressive **Assistant UI** (phone bottom sheet / full screen, tablet resizable side panel extending `OfflineAiPanel.tsx`, diff-preview **Apply** cards for edits, deterministic XLSX/compare helpers).
5. **`PC-023e`:** Execute full `AI_BENCHMARKS.md` suite on Low-End, Mid-Range, and Flagship Android 12+ hardware (plus prompt-injection & abstention suites) and issue PC-023 verification report.

---

## 2. PC-021 Acceptance Criteria Checklist

| Criterion | Status | Evidence |
| :--- | :---: | :--- |
| Repository baseline audited honestly (no fabricated files) | **PASS** | `docs/ai/AI_ARCHITECTURE.md §1`, citing `BASELINE.md` & verified workspace files |
| All candidate engines evaluated with verified repos & licenses | **PASS** | `docs/ai/INFERENCE_ENGINE_EVALUATION.md` (`search_web` verified 2027-01-02) |
| Model compatibility, quantization, RAM & license matrix complete | **PASS** | `docs/ai/MODEL_COMPATIBILITY.md` |
| Modular component architecture & dependency directions defined | **PASS** | `docs/ai/AI_ARCHITECTURE.md §3–5` (all 17 requested components mapped) |
| Manual SAF model import & validation flow specified | **PASS** | `docs/ai/MODEL_MANAGEMENT.md` |
| Local RAG pipeline, vector index & anti-hallucination citations designed | **PASS** | `docs/ai/LOCAL_RAG_ARCHITECTURE.md` |
| Format-honest document intelligence + OCR reuse defined | **PASS** | `docs/ai/DOCUMENT_INTELLIGENCE.md` |
| Android 12+ device profiling, thermal & `:ai` isolation specified | **PASS** | `docs/ai/DEVICE_RESOURCE_PROFILES.md` |
| Threat model covering prompt injection, hostile models & privacy complete | **PASS** | `docs/ai/PRIVACY_AND_SECURITY.md` |
| Reproducible benchmark plan (external vs unmeasured labeled honestly) | **PASS** | `docs/ai/AI_BENCHMARKS.md` |
| Zero production AI inference code written; unrelated modules untouched | **PASS** | Documentation-only milestone (`docs/ai/*`, `FEATURE_MATRIX.md`, `IMPLEMENTATION_BACKLOG.md`) |

---

## 3. Open Decisions Requiring Owner Approval Before `PC-022`

1. **Approve primary LLM engine:** Confirm **`llama.cpp` (`ggml-org/llama.cpp`, MIT)** on `arm64-v8a` CPU baseline (with optional experimental Vulkan/OpenCL toggle) inside isolated `:ai` process.
2. **Approve vector index:** Confirm **`sqlite-vec` (MIT OR Apache-2.0) + SQLite FTS5** (with flat INT8 cosine fallback for small indexes).
3. **Confirm F-Droid flavor policy:** Keep `INTERNET` absent and zero model weights bundled in the base APK (user SAF import only). Decide whether a separate future `play` flavor for NPU delegates (`LiteRT-LM` / `QNN`) is ever desired.
4. **Confirm package unification:** Approve standardizing new AI modules under `io.github.dikshant363.pdfcraft.ai.*` (and scheduling cleanup of mixed pre-PC-021 `feature/*` package names during Gradle wiring).
5. **Confirm Android/Rust CI access:** PC-022/PC-023 native compilation, 16 KB ELF alignment, JUnit, and device benchmarks require a host with Rust `1.95`, `cargo-ndk`, JDK 17, NDK `29.0.14206865`, and Android 12+ devices.

---

## 4. PC-021 Completion & Verification Report

- **Delivered:** All 10 design specifications under `docs/ai/` plus index links in `docs/audit/FEATURE_MATRIX.md` and `docs/roadmap/IMPLEMENTATION_BACKLOG.md`.
- **Code/dependency changes:** **None** (strictly design-only per PC-021 instructions; `package.json`, `src/`, `tests/`, and `apps/pdfcraft-android/` untouched).
- **Environment limitations:** This container has no Rust/JDK/Gradle/Android SDK/NDK or physical Android devices; therefore native compilation and on-device AI benchmarks were **not** executed and are honestly marked `UNMEASURED`.
- **Recommendation:** **PC-021 design meets all acceptance criteria** and is ready for owner review/approval before beginning `PC-022`.
