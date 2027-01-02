# PC-022: Manual Offline AI Model Import & In-App AI Model Hub

**Status:** Implemented & verified on Web companion (`src/ai/`, `src/components/AiModelHubModal.tsx`). Android Kotlin policy mirror written (`apps/pdfcraft-android/android/core/ai-models/`); Gradle build & native `llama.cpp` inference remain `NOT RUNNABLE` in this container.

---

## 1. Architecture & Shared Pipeline

Both **manual local `.gguf` file import** (system file picker) and **opt-in in-app downloads** flow through the exact same validation, hashing, compatibility, and installation pipeline (`validateAndInstallModelBytes` in `src/ai/modelPipeline.ts`):

1. **Filename & Extension Validation (`ggufValidator.ts`):** Rejects path traversal (`..`, `/`, `\`), control characters, and unsafe extensions (`.pt`, `.pth`, `.pkl`, `.pickle`, `.so`, `.apk`, `.dex`, `.exe`, `.sh`, `.py`, `.safetensors`, `.bin`).
2. **Untrusted-Binary Header Inspection (`parseAndValidateGguf`):**
   - Blocks ELF, MZ/PE, Android DEX, ZIP/PyTorch, Python pickle, `#!` scripts, and PDF headers before parsing.
   - Enforces GGUF magic (`0x46554747`), versions `2`/`3`, `tensor_count <= 100,000`, `metadata_kv_count <= 10,000`, `maxStringBytes = 1 MiB`, `maxArrayItems = 500,000`, `n_dims <= 8`, and tensor offsets within file length.
   - Extracts `general.architecture`, `general.name`, `general.file_type`, `context_length`, `embedding_length`, `block_count`, and `attention.head_count_kv`.
3. **Integrity Verification (`computeModelSha256Hex`):**
   - Computes real WebCrypto `SHA-256` checksum and verifies against expected checksum using constant-time comparison (`constantTimeHexEquals`).
   - Duplicate SHA-256 detection avoids redundant storage writes.
4. **Device-Aware Compatibility (`validateModelCompatibility`):**
   - Estimates total runtime RAM (`estimateModelRuntimeRamMb`) from **weights + runtime overhead + KV cache (scaled by context length, layers, hidden dim) + compute scratch**.
   - Classifies device profiles (`low-resource`, `balanced`, `performance`), flags 32-bit ABI (`armeabi-v7a`) limits, thermal warnings, low battery, and `2.2×` free-storage import headroom.
   - Classifies licenses (`permissive`, `community-notice`, `custom-restricted`).
   - Unsupported or corrupted models (`!canActivateModel(record)`) can **never** be activated.
5. **Content-Addressed Storage (`aiModelStorageBridge.ts`):**
   - Registry key format: `models/<category>/<sha256>/model.gguf`.
   - IndexedDB store (`pdfcraft_ai_models_v1`) with graceful in-memory fallback and `256 MB` Web blob safety cap.

---

## 2. Privacy & Offline-First Guarantees

- **`networkDiscoveryEnabled` defaults strictly to `false`.** Zero network calls happen unless the user explicitly enables *Allow model discovery & downloads*.
- **Downloading is the only network-capable operation.** Inference, document processing, embeddings, and RAG remain 100% offline.
- **No silent or automatic downloads.** No embedded API keys/tokens. No document uploads.
- **HTTPS allowlist (`ALLOWED_MODEL_SOURCE_HOSTS`):** `huggingface.co`, `cdn-lfs.huggingface.co`, `github.com`, `objects.githubusercontent.com`. Blocks `http:`, `localhost`, `127.0.0.1`, `::1`, RFC1918 private ranges, and `169.254.169.254`.
- **Gated repositories** (`Llama 3.2`, `Gemma 3`) are clearly labeled and never bypass authorization.

---

## 3. Android Native Blueprint (For CI / Gradle Host)

| Layer | Planned Library / API | License | Notes |
| :--- | :--- | :--- | :--- |
| Resumable HTTP downloads | `OkHttp 4` + HTTP `Range: bytes=<offset>-` | Apache-2.0 | Optional `tonyofrancis/Fetch2` (Apache-2.0) wrapper for queue persistence |
| Background execution | `AndroidX WorkManager` (foreground service) | Apache-2.0 | Respects battery, Wi-Fi-only preference, and pause/resume |
| Manual file picker | `ActivityResultContracts.OpenDocument` | AndroidX | Zero broad storage permissions needed |
| App-private storage | `context.noBackupFilesDir/ai_models/` + `StatFs` | Android SDK | Excluded from Android Auto Backup (`backup_rules.xml`) |
| Integrity & safety mirror | `core/ai-models/AiModelManagerPolicy.kt` | MIT / Apache-2.0 | Package `io.github.dikshant363.pdfcraft.ai.models` |
| Native inference runtime | `llama.cpp` inside isolated `:ai` process | MIT | Deferred to native Android/Rust CI build |

---

## 4. Known Limitations & Honest Disclosures

- **Browser CORS & multi-GB storage:** Direct browser fetches to `huggingface.co` / `cdn-lfs.huggingface.co` may be blocked by CORS or exceed the `256 MB` IndexedDB cap. On Web, the Downloads tab explains this honestly and directs users to download externally + use **Installed → Import Local Model (.gguf)**. Android uses native OkHttp Range downloads and app-private disk.
- **No inference execution on Web:** The Web companion validates, hashes, inspects, catalogs, activates, health-checks, and manages `.gguf` models. Actual token generation requires the native Android `llama.cpp` `:ai` process.
- **Pinned catalog SHA-256 values:** `expectedSha256` is optional in the curated static catalog until verified release hashes are pinned per build tag; users can paste an expected SHA-256 checksum during manual import.
- **Non-runnable in this container:** `rustc`, `cargo`, `java`, `gradle`, `adb`, and physical Android devices are absent here. `AiModelManagerPolicyTest.kt` has not been executed via Gradle yet.
