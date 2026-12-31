# PdfCraft Android — Module Dependency Graph (PC-002)

**Design Rule:** Strictly acyclic directed graph (DAG). Keep the Rust workspace intact at repository root (`crates/`, `apps/pdfcraft-android/`) to preserve upstream `storytold/pdfcraft` mergeability; modularize the Android Gradle build inside `apps/pdfcraft-android/android/`.

---

## 1. Adapted Directory & Module Layout

```text
pdfcraft-android/                           (Repo root — preserved!)
├── crates/                                 (Rust workspace: 33 existing + 1 new)
│   ├── engine/, render/, automation/,      (Existing shared PDF engine)
│   │   annot/, edit/, create/, forms/,
│   │   sign/, crypt/, js/, ocr/, redact/,
│   │   optimize/, organize/, ...
│   ├── export/ (+ src/as_xlsx.rs)          (Add PDF -> XLSX table writer)
│   └── office/                             (NEW: pure-Rust OOXML engine)
│
├── apps/pdfcraft-android/
│   ├── src/                                (Existing UniFFI bridge + catch_unwind)
│   ├── bindgen/                            (Existing UniFFI Kotlin generator)
│   └── android/                            (Gradle multi-module Android project)
│       ├── build-logic/                    (Convention plugins: android, compose, foss/play)
│       ├── app/                            (Thin wiring shell, MainActivity, Manifest, DI)
│       ├── core/
│       │   ├── model/                      (Pure Kotlin: DocumentKey, Capabilities, Errors)
│       │   ├── common/                     (Dispatchers, Result helpers, JobToken, logging)
│       │   ├── designsystem/               (M3 Expressive theme, Inter OFL, LucideIcons)
│       │   ├── security/                   (Keystore, LinkRouter, TempFileVault, PathGuard)
│       │   ├── storage/                    (SAF, MediaStore, DocumentFiles, CacheCleaner)
│       │   ├── database/                   (Room/SQLite DB, DAOs, migrations, DataStore)
│       │   └── bridge/                     (UniFFI wrapper, Engine, dispatcher pools)
│       ├── document/
│       │   ├── api/                        (DocumentAdapter, OfficeEngine, ConversionRegistry)
│       │   ├── pdf/                        (PdfDocumentAdapter -> core:bridge)
│       │   ├── office/                     (OfficeDocumentAdapter -> core:bridge/crates:office)
│       │   └── convert/                    (ConversionPipeline, stages, progress, warnings)
│       ├── feature/
│       │   ├── home/                       (Library, recents, folders, search, adaptive rail)
│       │   ├── viewer/                     (Canvas, tiles, text select, reading mode, TTS)
│       │   ├── pages/                      (Organize, reorder, rotate, crop, combine)
│       │   ├── annotate/                   (Comments, ink, shape snap, voice WAV)
│       │   ├── forms/                      (AcroForms, sandboxed JS trigger UI)
│       │   ├── signing/                    (Fill & Sign, Digital IDs, certificates)
│       │   ├── scanner/                    (System camera capture, deskew, page queue)
│       │   ├── export/                     (Export/Create/Compress sheets from Registry)
│       │   ├── office/                     (Native Compose DOCX/XLSX/PPTX editors)
│       │   ├── ai/                         (Model import UI, Q&A panel, summarize, semantic search)
│       │   ├── sync/                       (Sync setup, status, conflict resolution UI)
│       │   └── settings/                   (Theme, dynamic color, Licences, storage, AI limits)
│       ├── ai/
│       │   ├── api/                        (AiRuntime, ModelRepository, EmbeddingStore)
│       │   ├── models/                     (Manual SAF import, SHA-256, header validator)
│       │   ├── ocr/                        (OcrController -> core:bridge ocr_* tools)
│       │   ├── rag/                        (Chunker, binary vector index, citation builder)
│       │   └── runtime-llama/              (Isolated :ai service + llama.cpp / optional whisper.cpp)
│       ├── sync/
│       │   ├── api/                        (SyncProvider, SyncRecord, ConflictPolicy)
│       │   ├── saf/                        (Zero-permission external folder tree sync)
│       │   ├── webdav/                     (Optional RFC 4918 WebDAV client, flavor-gated)
│       │   └── engine/                     (WorkManager worker, ETag/SHA diffing, conflict saver)
│       └── distribution/
│           ├── fdroid/                     (Reproducible metadata, unsigned config, notices)
│           └── play/                       (AAB config, optional baseline profiles)
└── docs/                                   (audit/, architecture/, roadmap/)
```

---

## 2. Why This Adaptation (Instead of Moving Rust Into `rust/`)

- **Zero churn with upstream `storytold/pdfcraft`:** Moving `crates/` into a new `rust/` folder would break `Cargo.toml`, `xtask`, all desktop apps, and every future upstream merge.
- **Gradual extraction:** `app/` can initially keep existing screens working untouched while extracting `core:*` → `document:*` → `feature:*` one PR at a time (zero big-bang rewrite).
- **Flavor isolation:** Keeping `sync:webdav` and `ai:runtime-llama` as separate Gradle modules lets the `foss` F-Droid build exclude `INTERNET` or heavy native C++ runtimes cleanly when configured.

---

## 3. Module Dependency Graph

```mermaid
graph TD
    APP[":app (Shell, DI, MainActivity)"]

    subgraph FEATURES [":feature:* (UI + ViewModels)"]
        F_HOME["home"]
        F_VIEW["viewer"]
        F_PAGES["pages"]
        F_ANN["annotate"]
        F_FORMS["forms"]
        F_SIGN["signing"]
        F_SCAN["scanner"]
        F_EXP["export"]
        F_OFF["office"]
        F_AI["ai"]
        F_SYNC["sync"]
        F_SET["settings"]
    end

    subgraph DOCUMENT [":document:*"]
        D_API["document:api"]
        D_PDF["document:pdf"]
        D_OFF["document:office"]
        D_CONV["document:convert"]
    end

    subgraph AI_MOD [":ai:*"]
        AI_API["ai:api"]
        AI_MODS["ai:models"]
        AI_OCR["ai:ocr"]
        AI_RAG["ai:rag"]
        AI_LLAMA["ai:runtime-llama (:ai proc)"]
    end

    subgraph SYNC_MOD [":sync:*"]
        S_API["sync:api"]
        S_SAF["sync:saf"]
        S_DAV["sync:webdav (opt-in)"]
        S_ENG["sync:engine"]
    end

    subgraph CORE [":core:*"]
        C_MODEL["core:model"]
        C_COMMON["core:common"]
        C_DS["core:designsystem"]
        C_SEC["core:security"]
        C_STOR["core:storage"]
        C_DB["core:database"]
        C_BRIDGE["core:bridge"]
    end

    RUST["Rust Workspace (crates/* + libpdfcraft_android.so)"]

    APP --> FEATURES
    APP --> D_PDF & D_OFF & D_CONV
    APP --> AI_MODS & AI_OCR & AI_RAG & AI_LLAMA
    APP --> S_SAF & S_DAV & S_ENG
    APP --> CORE

    F_HOME & F_VIEW & F_PAGES & F_ANN & F_FORMS & F_SIGN & F_SCAN & F_EXP & F_OFF --> D_API & C_DS & C_COMMON & C_MODEL
    F_VIEW --> AI_OCR
    F_AI --> AI_API & D_API & C_DS
    F_SYNC --> S_API & C_DS
    F_SET --> C_DB & C_DS & C_SEC & AI_API & S_API

    D_PDF --> D_API & C_BRIDGE & C_STOR & C_SEC
    D_OFF --> D_API & C_BRIDGE & C_STOR
    D_CONV --> D_API & C_BRIDGE & C_STOR & C_SEC
    D_API --> C_MODEL & C_COMMON

    AI_MODS --> AI_API & C_STOR & C_DB & C_SEC
    AI_OCR --> AI_API & C_BRIDGE & D_API
    AI_RAG --> AI_API & C_DB & D_API
    AI_LLAMA --> AI_API & C_COMMON & C_MODEL
    AI_API --> C_MODEL & C_COMMON

    S_SAF --> S_API & C_STOR
    S_DAV --> S_API & C_SEC
    S_ENG --> S_API & C_DB & C_STOR & C_SEC
    S_API --> C_MODEL & C_COMMON

    C_BRIDGE --> C_MODEL & C_COMMON & RUST
    C_STOR --> C_MODEL & C_COMMON & C_SEC
    C_DB --> C_MODEL & C_COMMON
    C_SEC --> C_MODEL & C_COMMON
    C_DS --> C_MODEL
    C_COMMON --> C_MODEL
```

---

## 4. Strict Dependency Rules (Enforced via Gradle / Arch Tests)

| Rule | Rationale |
| :--- | :--- |
| **`feature:*` must NOT depend on another `feature:*`** | Navigation & cross-feature requests flow through `:app` route contracts or shared `document:api` / `ai:api` / `sync:api` interfaces. |
| **`core:model` has zero Android framework dependencies** | Pure Kotlin/JVM module → ultra-fast unit tests for capabilities, keys, errors, and validation logic. |
| **Only `core:bridge` may import `io.github.dikshant363.pdfcraft.core.*` (UniFFI)** | Isolates generated JNA/UniFFI bindings so FFI changes never ripple across UI modules. |
| **Only `sync:webdav` may declare `INTERNET` permission** | Guarantees the `foss` / offline build can verify zero network permissions via merged manifest assertion. |
| **Only `ai:runtime-llama` runs inside `android:process=":ai"`** | Isolates C++ `llama.cpp`/`whisper.cpp` memory and crash domain from PDF editing. |
| **No `feature:*` may directly construct `File` paths into `filesDir`/`cacheDir`** | All file access routes through `core:storage` (`DocumentFiles`) and `core:security` (`PathGuard`, `TempFileVault`). |
| **`feature:*` must NOT hardcode export/import format lists** | Must read dynamically from `ConversionRegistry` and `DocumentCapabilities`. |
