# PdfCraft Android — Component & Data-Flow Diagrams (PC-002)

All diagrams reflect the production target architecture defined in `TARGET_ARCHITECTURE.md` and `MODULE_DEPENDENCY_GRAPH.md`.

---

## 1. Component Architecture & Process Boundaries

```mermaid
flowchart TB
    subgraph MAIN["Main Process: io.github.dikshant363.pdfcraft"]
        UI["Jetpack Compose UI (WindowSizeClass / M3 Expressive)"]
        CTRL["Feature Controllers (Viewer, Office, Forms, Signing, Scan, Export, Sync, AI)"]
        DOC["Document Layer (PdfAdapter, OfficeAdapter, ConversionPipeline)"]
        SEC["Security Layer (LinkRouter, TempFileVault, PathGuard, Keystore)"]
        STOR["Storage Layer (SAF, MediaStore, Room DB, DataStore, CacheCleaner)"]
        BRIDGE["core:bridge (Dispatchers + JobToken + UniFFI Wrapper)"]
        RUST["libpdfcraft_android.so (catch_unwind + 34 Rust Crates)"]
    end

    subgraph AIPROC["Isolated Process: :ai"]
        AISVC["AiInferenceService (AIDL + FD Streaming)"]
        LLAMA["llama.cpp / whisper.cpp (MIT, arm64-v8a)"]
        MEM["Thermal & RAM Guard (auto-unload)"]
    end

    subgraph SYS["Android OS & External Providers"]
        SAF["SAF / MediaStore / Camera App / PrintManager"]
        SYNCTREE["External Sync Folder (Syncthing / Nextcloud App)"]
        WEBDAV["User WebDAV Server (opt-in flavor only)"]
        TTS["System TTS + ReadAloudService (mediaPlayback)"]
    end

    UI --> CTRL
    CTRL --> DOC & SEC & STOR & TTS
    DOC --> BRIDGE --> RUST
    CTRL <-->|"AIDL / ParcelFileDescriptor"| AISVC
    AISVC --> LLAMA & MEM
    STOR <--> SAF & SYNCTREE
    STOR -.->|"sync:webdav (opt-in HTTPS)"| WEBDAV
```

---

## 2. PDF Open → Render → Edit → Atomic Save Data Flow

```mermaid
sequenceDiagram
    actor User
    participant SAF as Android SAF / Intent
    participant Store as core:storage (DocumentFiles)
    participant Bridge as core:bridge
    participant Rust as MobileSession (Rust)
    participant DB as core:database (Room)

    User->>SAF: Open PDF (content:// URI)
    SAF->>Store: Stream to filesDir/Documents/<sha_12>/.name.part
    Store->>Store: Compute SHA-256 + atomic rename
    Store->>Bridge: open(canonicalPath, password?)
    Bridge->>Rust: catch_unwind { session.open(...) }
    Rust-->>Bridge: DocumentInfo (SessionHandle, caps, encrypted)
    Bridge-->>DB: Upsert document row keyed by SHA-256

    par Tile Rendering (renders: 2 threads)
        Bridge->>Rust: render_page(handle, page, scale, tileRect)
        Rust-->>Bridge: RGBA Bitmap buffer
    and Metadata Load
        Bridge->>Rust: outline, links, comments, widgets
    end

    User->>Bridge: Mutate (highlight / form / ink / text)
    Bridge->>Rust: execute(tool, args, jobToken) [commands: 1 thread]
    Rust-->>Bridge: Updated revision + undo token

    User->>Store: Save / Auto-flush on onStop()
    Bridge->>Rust: save to .tmp (atomic write)
    Store->>SAF: Write back if writable URI (else prompt Save Copy)
    Store->>DB: Update lastModified & syncDirty=true
```

---

## 3. Unified Conversion Pipeline Data Flow

```mermaid
flowchart LR
    SRC["Source URI / Document"] --> REG{"ConversionRegistry\nsupports(src, dst)?"}
    REG -- No --> DENY["UI disables / hides option\n(no broken promises)"]
    REG -- Yes --> VAL["ValidateSource\n(size, magic bytes, perms)"]
    VAL --> ING["IngestToWorkspace\n(.part atomic copy)"]
    ING --> PLAN["Plan\n(page count, mem budget,\nestimated truncation)"]
    PLAN --> EXEC["Execute in Rust\n(JobToken cancel + progress)"]
    EXEC --> CHECK["ValidateOutput\n(non-empty, magic bytes,\ncollect ConversionWarning[])"]
    CHECK --> DELIV["Deliver\n(SAF / Downloads / Share / Open)"]
    DELIV --> CLEAN["CleanupTemp\n(TempFileVault delete)"]
```

---

## 4. Scanner → OCR → Searchable PDF Flow

```mermaid
flowchart LR
    CAM["System IMAGE_CAPTURE\n(no CAMERA perm)"] --> NORM["EXIF Rotate + Deskew\n+ Contrast Preset"]
    GAL["Gallery Picker\n(PickVisualMedia)"] --> NORM
    NORM --> QUEUE["ScanSession Queue\n(reorder / retake)"]
    QUEUE --> CREATE["pdfcraft-create\n(Image PDF)"]
    CREATE --> CHECK{"OCR models\nin filesDir/models/ocr/?"}
    CHECK -- No --> PROMPT["Banner: Import OCR models\n(manual SAF import)"]
    CHECK -- Yes --> OCR["crates/ocr (ocrs + rten)\nPage-by-page + JobToken"]
    OCR --> LAYER["Embed invisible\nsearchable text layer\n(undoable edit)"]
    LAYER --> SAVE["Atomic Save / Open in Viewer"]
```

---

## 5. Offline AI Manual Model Import & RAG Q&A Data Flow

```mermaid
flowchart TB
    subgraph IMPORT["Manual Model Import (100% Offline)"]
        PICK["User picks .gguf / .rten / .bin\nvia SAF OPEN_DOCUMENT"] --> SPACE{"Free disk >= 2x\n+ 256 MB?"}
        SPACE -- No --> ERR["Structured Error:\nInsufficientStorage"]
        SPACE -- Yes --> STREAM["Stream to .part +\nSHA-256 + Magic/Header Check\n(GGUF/RTEN only, no pickle)"]
        STREAM --> REG["Atomic rename +\nInsert ModelRecord in Room"]
    end

    subgraph QA["Local RAG Q&A (Untrusted Doc Text Boundary)"]
        TXT["Extract text chunks\n(page + bbox + docSha256)"] --> EMB["rten Embedder\n(local CPU)"]
        EMB --> VEC["Binary Vector Index\n(filesDir/ai-index/)"]
        Q["User Question"] --> QEMB["Embed Question"] --> TOPK["Top-K Cosine Retrieval"]
        VEC --> TOPK
        TOPK --> PROMPT["Sandboxed Prompt\n(doc text marked UNTRUSTED;\nzero tool execution)"]
        PROMPT -->|"AIDL / FD"| LLM[":ai Process — llama.cpp\n(streaming tokens + cancel)"]
        LLM --> OUT["Cited Answer\n(click citation -> jump to page)"]
    end

    REG --> LLM
```

---

## 6. User-Managed Sync & Conflict Resolution Flow

```mermaid
flowchart TB
    EDIT["Local Save / onStop()"] --> DIRTY["Mark syncDirty=true\n(Room sync_state by docSha256)"]
    DIRTY --> WM["WorkManager SyncWorker\n(user constraints: Wi-Fi / battery)"]
    WM --> PROV{"SyncProvider"}
    PROV --> SAFP["sync:saf\n(OPEN_DOCUMENT_TREE,\nzero INTERNET perm)"]
    PROV --> DAVP["sync:webdav\n(opt-in HTTPS + If-Match,\nKeystore creds)"]
    SAFP & DAVP --> EXCL{"Excluded?\n(digital-ids, creds,\ncache, models, thumbs)"}
    EXCL -- Yes --> SKIP["Skip (never sync)"]
    EXCL -- No --> DIFF{"Compare localSha,\nremoteEtag, lastSyncedSha"}
    DIFF -- "Local only changed" --> PUSH["Atomic Upload\n(.part / If-Match ETag)"]
    DIFF -- "Remote only changed" --> PULL["Download .part -> Verify\nSHA/PDF magic -> Rename"]
    DIFF -- "Both changed!" --> CONF["Preserve BOTH:\nWrite conflict copy +\nNotify User to resolve"]
    PUSH & PULL --> SYNCED["Update lastSyncedSha\n+ sync bookmarks sidecar"]
```

---

## 7. Security Trust-Boundary Diagram

```text
╔═══════════════════════════ UNTRUSTED INPUTS ═══════════════════════════╗
║  External PDFs │ OOXML Archives │ Images/WAV │ PDF JS │ AI Models     ║
║  External Links (URLs) │ Remote WebDAV Responses │ SAF Tree Contents   ║
╚════════════════════════════════════╤═══════════════════════════════════╝
                                     │
         ┌───────────────────────────┴───────────────────────────┐
         │  INPUT HARDENING GATE                                 │
         │  • PathGuard (canonicalPath + File.separator)         │
         │  • Size / ZIP ratio (100:1) / XML depth (128) caps    │
         │  • Safe magic-byte checks (PDF/PNG/GGUF/RTEN)         │
         │  • LinkRouter scheme allowlist (http/https/mailto/tel)│
         └───────────────────────────┬───────────────────────────┘
                                     │
  ┌──────────────────────────────────┴──────────────────────────────────┐
  │ TRUSTED APP CORE (Main Process, allowBackup=false, no INTERNET*)    │
  │  • Rust Engine: #![forbid(unsafe_code)] + catch_unwind + boa sandbox│
  │  • TempFileVault: deletes decrypted print copies in onFinish()      │
  │  • Android Keystore: wraps WebDAV creds & optional ID passwords     │
  │  • FileProvider (exported=false): cache/share/ & cache/camera/ only │
  │  • Zero macro execution │ Zero silent downloads │ Zero telemetry    │
  └──────────────────────────┬──────────────────────────────────────────┘
                             │ One-way data only (no tool/file/link exec)
                             ▼
  ┌─────────────────────────────────────────────────────────────────────┐
  │ ISOLATED AI PROCESS (:ai) — No access to digital-ids/ or signing    │
  └─────────────────────────────────────────────────────────────────────┘
  *foss flavor has zero INTERNET; optional webdav flavor adds HTTPS only.
```
