# PC-021: PdfCraft On-Device AI System Architecture

**Status:** Design specification only — **no production AI inference implemented in PC-021**.  
**Target repository:** `https://github.com/dikshant363/pdfcraft-android` (`android-port` @ `8cd630a77f63afe150b1f53cf07d1d942758f4c6`)  
**Workspace note:** Verified read-only against active `/app/applet` web/TS workspace (`src/`, `tests/`, `docs/`) and Kotlin foundation/policy mirrors under `apps/pdfcraft-android/android/`. Native Rust (`crates/*`) and Gradle files (`build.gradle.kts`, `AndroidManifest.xml`) are **not** present in this container; references to upstream Android/Rust code cite `docs/audit/BASELINE.md`.  
**Platform:** Android 12+ (`minSdk = 31`, `targetSdk = 36`, `compileSdk = 37`), Kotlin + existing Rust engine (UniFFI).  
**Distribution:** Open source (`MIT OR Apache-2.0`), Google Play and F-Droid (`INTERNET` permission absent in `foss` builds).

---

## 1. Repository Baseline Findings (Verified)

| Layer | Actual Baseline State | Impact on AI Design |
| :--- | :--- | :--- |
| **Document Adapters (`src/document/types.ts`)** | Unified `DocumentAdapter`, `DocumentSession`, `DocumentCapabilities`, `CancellationToken`, `TempFileManager` across 19 formats (`pdf`, `docx`, `xlsx`, `pptx`, `rtf`, `odt`, `ods`, `odp`, `epub`, `txt`, `csv`, `tsv`, `markdown`, `html`, `xml`, `json`, `jpg`, `png`, `webp`). | AI consumes extracted text/structure **only through adapters**, never via PDF-specific internals. |
| **OCR Subsystem (`PC-020` / upstream `crates/ocr`)** | Web TS: `src/ocr/` (built-in basic Latin `eng`; `hin`/`guj` honestly gated as `pack-required`). Upstream Android: `crates/ocr` (`ocrs 0.13.1`, `rten 0.26.0`), models missing from repo (`docs/audit/OFFLINE_AI_EVALUATION.md`). | AI reads recognized page text & confidence metadata directly from the OCR pipeline; zero duplicate OCR logic. |
| **Storage & Security (`apps/pdfcraft-android/android/core/`)** | `SafStorageManager` (atomic `.part` → rename, SHA-256 `DocumentKey`, no `MANAGE_EXTERNAL_STORAGE`), `PathGuard` (canonical separator boundary), `TempFileVault` (zero-overwrite & orphan sweep), `LinkRouter` (URI scheme allowlist), `Sha256Hasher`. | AI model import & RAG temp files **reuse** `PathGuard`, `Sha256Hasher`, `TempFileVault`, and `SafStorageManager` patterns directly. |
| **DI & Background Work (`AppContainer.kt`)** | Constructor-based manual DI (`AppContainer` — zero Hilt/Koin/Dagger), `AppDispatchers`, `BackgroundTaskScheduler` (`WorkManagerTaskScheduler`), `PdfCraftDatabase` (Room). | Add `aiContainer` lazily to `AppContainer`; run background RAG indexing via `WorkManager`; zero DI framework bloat. |
| **Existing AI Code** | Zero LLM, embedding, reranking, or RAG code exists. Only `src/components/OfflineAiPanel.tsx` (honest resizable side panel stating offline model required) and `docs/audit/OFFLINE_AI_EVALUATION.md` (PC-001). | Clean greenfield module addition without rewriting existing PDF/Office/Scanner/OCR features. |
| **Dependencies (`package.json`)** | Web workspace has only `lucide-react`, `pdf-lib`, `pdfjs-dist`, `react`, `react-dom` (`bun audit`: 0 vulnerabilities). Upstream Android uses AGP `9.2.1`, Kotlin `2.3.21`, Compose BOM `2026.09.00`, NDK `29.0.14206865`, `arm64-v8a` + `x86_64`. | Zero new dependencies added in PC-021. Future native AI binaries must be optional/feature-gated and F-Droid reproducible. |
| **Offline Posture & Permissions** | `INTERNET` permission is **absent** in `foss` builds (`PC004_GRADLE_INTEGRATION.md`, `BASELINE.md`). | Base app remains 100% offline with **zero** automatic model downloads or remote inference. |

---

## 2. Hard Architectural Constraints

1. **100% on-device execution:** No cloud LLM APIs, no remote inference endpoints, no mandatory API keys.
2. **Zero automatic downloads:** All models (LLM, embedding, reranker, OCR) must be explicitly imported by the user via Android Storage Access Framework (`ACTION_OPEN_DOCUMENT`) or explicitly bundled only under verified open licenses in `ATTRIBUTION.toml`.
3. **App-private confined storage:** Imported weights live in `filesDir/ai/models/<category>/<sha256>/`, isolated from shared storage and protected by `PathGuard`.
4. **Non-destructive add-on:** Existing Rust PDF engine (`crates/*`), Office editors, Scanner (`PC-019`), OCR (`PC-020`), and document library remain unchanged when AI is absent or disabled.
5. **Process isolation (`:ai`):** Heavy LLM/embedding inference executes in a separate Android service process (`android:process=":ai"`) connected via Binder/AIDL (or Unix domain socket) so an OOM kill during inference **never** crashes the main reader or loses unsaved annotations.
6. **Never execute untrusted files:** Only safe tensor/GGUF/ONNX containers are accepted (Python `pickle`/PyTorch `.pt`/`.pth` are strictly rejected).
7. **Read-only by default:** AI never edits, saves, signs, or deletes original documents without explicit user confirmation of the proposed diff.

---

## 3. Proposed Module Layout & Dependency Directions

Adapts cleanly to the existing `apps/pdfcraft-android/android/` multi-module structure (`core/*` + `feature/*`):

```text
apps/pdfcraft-android/android/
├── core/ai-contract/          # Pure Kotlin interfaces, DTOs, error types, capability flags (zero native libs)
├── core/ai-models/            # AIModelManager, AIModelImporter, AIModelValidator, AIModelRegistry (SAF + SHA-256)
├── core/ai-rag/               # AIDocumentProcessor, chunker, AIEmbeddingEngine, AIRetrievalEngine, vector store
├── core/ai-runtime/           # AIInferenceEngine impls (llama.cpp JNI / rten bridge), :ai process service, AIResourceMonitor
├── core/ai-orchestrator/      # AIOrchestrator, AIPromptManager, AIContextManager, AITokenStreamer, AITaskManager, AIPrivacyManager
└── feature/ai-assistant/      # Material 3 Expressive UI (phone bottom sheet/screen, tablet resizable side panel, Model Manager UI)
```

> **Package naming note:** Standardize all new PC-022+ Android AI modules under `io.github.dikshant363.pdfcraft.ai.*` (matching `applicationId` and `core/*` modules). Existing pre-PC-021 policy mirrors use mixed names (`com.pdfcraft.feature.*` / `ai.storyteller.pdfcraft.*`); unify separately during Gradle wiring.

### Dependency Graph (Strict Acyclic)

```text
feature/ai-assistant
    └── core/ai-orchestrator
            ├── core/ai-contract
            ├── core/ai-models ──► core/security (PathGuard, Sha256Hasher) + core/storage (SafStorage)
            ├── core/ai-rag    ──► core/ai-contract + core/model (DocumentKey, DocumentFormat)
            └── core/ai-runtime ──► core/ai-contract (IPC boundary to :ai process)
```

- **UI (`feature/ai-assistant`)** never calls `llama.cpp`, `sqlite-vec`, or `rten` directly.
- **Core PDF/Office/OCR modules** never depend on `core/ai-*` (AI is strictly an optional add-on).
- **Document extraction (`AIDocumentProcessor`)** reads only through `DocumentAdapter` / `PdfEngineFacade` / OCR text interfaces.

---

## 4. Component Specifications

| Component | Module | Responsibility & Key Contract |
| :--- | :--- | :--- |
| **`AIOrchestrator`** | `core/ai-orchestrator` | Top-level entry point coordinating privacy checks, resource checks, RAG retrieval, prompt construction, inference streaming, citation verification, and task cancellation. |
| **`AIInferenceEngine`** | `core/ai-contract` | Engine-agnostic interface: `load(modelRef, config)`, `generate(request, onToken)`, `countTokens(text)`, `cancel(requestId)`, `unload()`, `capabilities()`. Allows swapping `llama.cpp`, `LiteRT-LM` (optional Play flavor), or mock test engines. |
| **`AIModelManager`** | `core/ai-models` | Lifecycle façade exposing `importModel`, `listModels`, `inspect`, `activate`, `switchActive`, `remove`, `healthCheck`, and `getStorageSummary`. |
| **`AIModelImporter`** | `core/ai-models` | Streams SAF `Uri` → `.part` file in app-private storage with free-space check (`≥ 2×` model size), progress callbacks, cancellation, atomic rename, and crash recovery. |
| **`AIModelValidator`** | `core/ai-models` | Magic-byte, header, version, architecture, tensor-count, metadata-size, and quantization validator (`GGUF` v2/v3, `ONNX`, `RTEN`). Rejects `pickle`, ZIP bombs, symlinks, and unknown architectures before `mmap`. |
| **`AIModelRegistry`** | `core/ai-models` | Atomic JSON + Room-backed metadata catalog storing `modelId`, `sha256`, `category`, `format`, `architecture`, `quantization`, `contextLength`, `license`, `provenance`, `importedAt`, `verifiedAt`. |
| **`AIModelRuntime`** | `core/ai-runtime` | Manages single active resident LLM (plus optional tiny embedding model) inside `:ai` process, `mmap` lifecycle, idle auto-unload timer, and `onTrimMemory` eviction. |
| **`AIPromptManager`** | `core/ai-orchestrator` | Versioned, template-driven system prompts (summary, Q&A, explain, extract entities, study notes, flashcards, quiz, compare, rewrite, translate). Wraps document excerpts in strict untrusted-data delimiters. |
| **`AIContextManager`** | `core/ai-orchestrator` | Token-budget allocator dividing `contextLimit` across system prompt, user query, retrieved chunks, active selection, and reserved output tokens (never silently overflows context window). |
| **`AITokenStreamer`** | `core/ai-orchestrator` | Backpressure-safe Kotlin `Flow<TokenEvent>` emitting `Started`, `Delta`, `Citation`, `Completed(stats)`, `Cancelled`, and `Failed(error)` across IPC with throttled UI batching (~16–33 ms). |
| **`AITaskManager`** | `core/ai-orchestrator` | Serializes interactive inference requests (1 active LLM generation at a time), queues background RAG indexing in `WorkManager`, and enforces cancellation tokens cleanly. |
| **`AIEmbeddingEngine`** | `core/ai-rag` | Local dense vector encoder behind a narrow `embed(texts: List<String>, mode: Query|Passage)` interface (default target: quantized `bge-small-en-v1.5` / `multilingual-e5-small` via `rten` or `llama.cpp` embedding mode). |
| **`AIRetrievalEngine`** | `core/ai-rag` | Hybrid local retrieval (BM25/FTS5 lexical + cosine vector similarity via `sqlite-vec` or flat quantized binary index + optional RRF fusion & reranking). Strict `DocumentKey` scoping. |
| **`AIDocumentProcessor`** | `core/ai-rag` | Extracts normalized text + page/section/sheet/slide anchors from PDF, DOCX, XLSX, PPTX, OCR output, and structured text formats using existing adapters. Never duplicates parsers. |
| **`AIDocumentAssistant`** | `core/ai-orchestrator` | High-level domain service backing chat, document summary, selection explain, compare, and Office-specific workflows with explicit user-confirmed edit proposals. |
| **`AIPrivacyManager`** | `core/ai-orchestrator` | Enforces per-document isolation, explicit multi-doc selection consent, log redaction (zero document text or prompts in logs), sensitive temp-file scrubbing, and offline-only policy checks. |
| **`AIResourceMonitor`** | `core/ai-runtime` | Evaluates RAM (`ActivityManager.MemoryInfo`), CPU ISA (`arm64-v8a`, `dotprod`, `i8mm`), thermal state (`PowerManager.addThermalStatusListener`), battery, and storage; enforces Low/Balanced/Performance profiles. |

---

## 5. Core Kotlin Interface Sketch (Design Contract Only — Not Implemented Yet)

```kotlin
interface AIInferenceEngine {
    val engineId: String
    suspend fun load(spec: ModelLoadSpec): AppResult<LoadedModelInfo>
    fun generate(request: InferenceRequest, token: JobToken): Flow<TokenEvent>
    suspend fun countTokens(text: String): AppResult<Int>
    suspend fun unload(): Unit
    fun capabilities(): EngineCapabilities
}

interface AIEmbeddingEngine {
    val modelId: String
    val dimensions: Int
    suspend fun embed(texts: List<String>, mode: EmbedMode, token: JobToken): AppResult<List<FloatArray>>
    suspend fun unload(): Unit
}

data class InferenceRequest(
    val requestId: String,
    val systemPrompt: String,
    val userPrompt: String,
    val contextChunks: List<UntrustedContextChunk>,
    val maxNewTokens: Int,
    val temperature: Float,
    val stopSequences: List<String>,
)
```

---

## 6. UI / UX Integration Specification (Material 3 Expressive)

| Viewport | Layout | Key Interactive Elements |
| :--- | :--- | :--- |
| **Phone (`< 600 dp`)** | Dedicated full-screen assistant route or modal `ModalBottomSheet` (expandable 50% / 90%) launched from toolbar sparkle/assistant icon or text selection menu. | Offline badge, active model chip (or **Import Model** CTA), active document scope chip, task shortcuts (Summarize, Ask, Explain, Key Points, Quiz), token stream + Stop button, tappable page/section citations, RAM/thermal status pill. |
| **Tablet (`≥ 600 dp`, expanded `≥ 840 dp`)** | Resizable contextual right side panel (280–480 dp, drag + keyboard accessible — extending the existing `OfflineAiPanel.tsx` interaction pattern) alongside PDF/Office viewer. | Same core controls + side-by-side citation jump highlighting exact source passage in open viewer without leaving document. |
| **Model Manager Screen** | Reachable from Settings ▸ Offline AI Models and from the model selector chip. | Installed models table (quantization, context, size, SHA-256, license, RAM suitability badge), **Import local model (SAF)** button with progress/cancel, Activate / Unload / Health check / Delete actions, offline compatibility guide (zero silent downloads). |

**Honest UI rule:** Every AI button either executes a real imported-model workflow or opens the honest **Model Manager / Import Model** prompt — zero decorative fake AI controls.

---

## 7. Related PC-021 Design Documents

- `docs/ai/INFERENCE_ENGINE_EVALUATION.md`
- `docs/ai/MODEL_COMPATIBILITY.md`
- `docs/ai/MODEL_MANAGEMENT.md`
- `docs/ai/LOCAL_RAG_ARCHITECTURE.md`
- `docs/ai/DOCUMENT_INTELLIGENCE.md`
- `docs/ai/DEVICE_RESOURCE_PROFILES.md`
- `docs/ai/PRIVACY_AND_SECURITY.md`
- `docs/ai/AI_BENCHMARKS.md`
- `docs/ai/AI_IMPLEMENTATION_ROADMAP.md`
