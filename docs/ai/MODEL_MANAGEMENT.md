# PC-021: Local AI Model Management Design

**Milestone target:** `PC-022` (specification only — not implemented in PC-021).  
**Core rule:** Zero automatic/silent model downloads. Every model enters PdfCraft exclusively via explicit user selection through Android Storage Access Framework (`ACTION_OPEN_DOCUMENT`).

---

## 1. App-Private Storage Layout

Reuses `PathGuard` (`core/security/SecurityPrimitives.kt`) to enforce canonical directory boundaries and prevent symlink/prefix escapes:

```text
filesDir/
└── ai/
    ├── registry.json.tmp / registry.json   # Atomic metadata registry (mirrored in Room for fast UI queries)
    ├── staging/                            # In-flight `.part` downloads/imports (swept on startup if orphaned)
    └── models/
        ├── llm/<sha256>/model.gguf
        ├── embedding/<sha256>/model.gguf
        ├── reranker/<sha256>/model.gguf
        └── ocr/<lang>/<code>.traineddata   # Handled by PC-020 OCR pack registry
```

- **No broad storage permission:** `MANAGE_EXTERNAL_STORAGE` is never requested.
- **No silent replacement:** Duplicate SHA-256 imports warn *"Model already installed"* and reuse or discard `.part` cleanly. Importing a newer file with the same display name keeps both under unique `sha256` directories unless the user explicitly deletes the old entry.
- **Content-addressed identity:** Filenames from SAF providers are sanitized purely for UI display; internal disk paths use `<sha256>` hex only.

---

## 2. Manual Import Flow (`AIModelImporter`)

1. **User launches SAF picker:** `Intent.ACTION_OPEN_DOCUMENT` (`*/*` or `application/octet-stream` because Android MIME registries rarely know `.gguf`).
2. **Pre-flight checks:** Query `OpenableColumns.DISPLAY_NAME` & `SIZE`. Check `StatFs` available disk space — require **`freeBytes ≥ 2.2 × declaredSize`** (headroom during streaming copy + atomic rename + safety margin). Reject files exceeding hard safety cap (**12 GiB** LLM, **1 GiB** embedding/reranker).
3. **Header peek (fail fast before copying GBs):** Read first 4–64 KiB and validate magic bytes (`GGUF` = `0x47 0x47 0x55 0x46`, reject pickle/ELF/ZIP/DEX/PDF/empty).
4. **Cancellable streaming copy + hashing:** Stream in 64 KiB chunks into `filesDir/ai/staging/<uuid>.part`, updating `MessageDigest("SHA-256")` incrementally, emitting progress (`bytesCopied / totalBytes`), and honoring `JobToken` cancellation. Call `output.fd.sync()`.
5. **Full structural validation (`AIModelValidator`):** Parse GGUF v2/v3 metadata and tensor directory with strict bounds checks (see §3).
6. **Commit atomically:** Move `.part` → `filesDir/ai/models/<category>/<sha256>/model.gguf`. Write updated `registry.json` via temp file + `fsync` + atomic rename.
7. **Crash / interruption recovery:** On app startup, `AIModelManager.sweepStaging()` deletes any stale `.part` files older than 1 hour (or immediately on explicit cancel) and marks any missing-on-disk registry entries as `CORRUPTED_MISSING`.

---

## 3. Structural Validation Rules (`AIModelValidator`)

Before any model is registered or passed to `mmap`/native code:

- **Extension & magic consistency:** `.gguf` must begin with `GGUF` ASCII magic + version `2` or `3`. Reject executables (`ELF`, `MZ`, `dex`), archives (`PK\x03\x04`), Python pickle (`\x80\x02`–`\x80\x05`), or scripts (`#!`).
- **Bounded header parsing:**
  - `tensor_count`: `1 .. 100_000`
  - `metadata_kv_count`: `0 .. 10_000`
  - Max single metadata string length: `1 MiB` (prevents OOM header bombs)
  - Max metadata array length: `500_000` entries (tokenizer vocab safety cap)
  - Verify tensor data offsets + sizes stay strictly within `fileLength` (checked 64-bit arithmetic, zero overflow)
- **Architecture allowlist:** Accept only architectures verified supported by the pinned `llama.cpp` build (e.g., `llama`, `qwen2`, `qwen3`, `gemma3`, `phi3`, `nomic-bert`, `bert`). Unknown architectures import as `UNSUPPORTED_ARCHITECTURE` with actionable error rather than crashing native code.
- **Metadata extracted for UI:** `general.name`, `general.architecture`, `general.quantization_version`, file type (`Q4_K_M`, `Q8_0`, etc.), `<arch>.context_length`, `<arch>.embedding_length`, `<arch>.block_count`, parameter estimate, disk bytes, `sha256`.
- **Optional user-supplied checksum verification:** Users can paste an expected SHA-256 hex string from the official model card to confirm exact integrity (never silently assumed safe without provenance display).

---

## 4. Lifecycle, Health Check & Suitability Assessment

| Action | Behavior |
| :--- | :--- |
| **Suitability Badge** | Computed from `AIResourceMonitor` + file size: **Recommended** (`ramFree ≥ 1.6 × estTotalRam`), **Tight (May be slow)** (`1.2× – 1.6×`), **Exceeds RAM (Blocked)** (`< 1.2×` unless user overrides risk dialog on non-fatal threshold). |
| **Activate / Switch** | Unloads previous active LLM cleanly inside `:ai` process, waits for memory reclamation (`onTrimMemory` safe), validates file still exists & matches recorded size/header, then loads new model. Never silently switches models. |
| **Health Check** | Verifies file existence, readable permissions, header integrity, optional full SHA-256 re-hash, and (optionally) 1-token dummy load/unload probe in `:ai` process. |
| **Unload from RAM** | Releases KV cache + `mmap` handles immediately without deleting weights from disk. |
| **Delete** | Unloads if active, deletes `<sha256>` directory + removes registry entry, triggers storage summary refresh. Never touches user documents or unrelated RAG indexes (prompts whether to invalidate embeddings if deleting active embedding model). |

---

## 5. Offline Model Compatibility Guide (No Network)

Ship a **static, read-only JSON catalog** bundled inside app resources listing verified open-license models (`Qwen3-0.6B/1.7B/4B`, `SmolLM2`, `Phi-4-mini`, `multilingual-e5-small`, `nomic-embed-text-v1.5`) with:
- Official source URL (opened only if the user taps via `LinkRouter` external confirmation — **zero in-app downloading**)
- Expected quantization, file size, RAM tier, license name, and known SHA-256s
- Clear reminder that users must check the model license before commercial or redistribution use.
