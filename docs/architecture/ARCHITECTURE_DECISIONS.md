# PdfCraft Android — Architecture Decisions (ADRs)

**Context:** Baseline decisions aligned with the PdfCraft Android product goals: preserve PdfCraft identity, target Android phones & tablets (min API 31), Material 3 Expressive UI, preserve and upgrade the existing Rust PDF engine, fully offline AI (no cloud AI), open-source distribution on Google Play & F-Droid, long-term document workstation.

---

## ADR-001: Preserve `android-port` as the Authoritative Baseline Branch
- **Status:** Accepted
- **Evidence:** `android-port` (`8cd630a7`) contains the full Android Kotlin/Compose app and Rust UniFFI bridge, ahead of `android/development` (`v0.18.0-rc.1`) by 78 files (+2,379 / -309). `main` (`e2615187`) has no `apps/pdfcraft-android/` directory.
- **Decision:** Base all future Android development and release gates on `android-port`. Track upstream `storytold/pdfcraft` (`main`) via periodic documented sync branches rather than rewriting the port.
- **Consequences:** Requires keeping `docs/audit/*` synchronized with `android-port` commits; avoids losing post-RC1 fixes to `DigitalIds.kt`, `Forms.kt`, `VoiceRecorder.kt`, and `src/lib.rs`.

## ADR-002: Preserve and Upgrade the Shared Rust PDF Engine
- **Status:** Accepted
- **Evidence:** 33 workspace crates already deliver rendering (`hayro`/`vello_cpu`), annotation, editing, forms, sandboxed JS (`boa_engine`), signing (`aws-lc-rs`), redaction, OCR (`ocrs`/`rten`), and organization with `#![forbid(unsafe_code)]`.
- **Decision:** Keep the Rust engine as the single source of truth for PDF semantics across desktop and Android. Expose new capabilities through typed `MobileSession` methods or `pdfcraft-automation` tools rather than duplicating PDF logic in Kotlin.
- **Consequences:** Maintains cross-platform fidelity and safety. Requires widening CI clippy checks to cover all crates linked by `pdfcraft-android` and adding a `catch_unwind` boundary around `MobileSession::execute`.

## ADR-003: Keep UniFFI (`0.32.2`) with Explicit MPL-2.0 License Governance
- **Status:** Proposed (Needs Policy Sign-Off)
- **Evidence:** `apps/pdfcraft-android/Cargo.toml` depends on `uniffi = "=0.32.2"` (MPL-2.0), which conflicts with `deny.toml:10-22` (omits `MPL-2.0`).
- **Decision:** Prefer retaining UniFFI (file-level copyleft MPL-2.0 does not infect `MIT OR Apache-2.0` project files when unmodified) by adding a tightly scoped `[[licenses.exceptions]]` entry in `deny.toml` for `uniffi*`, bundling the full MPL-2.0 notice in `pdfcraftLicences`, and documenting it in `LICENCE_REPORT.md` / `SBOM.md`. Only replace UniFFI if strict permissive-only policy forbids MPL-2.0.
- **Consequences:** Avoids a risky FFI rewrite while resolving the current CI/policy contradiction.

## ADR-004: Target Android 12 (`minSdk = 31`), `targetSdk = 36`, Adaptive Tablets & Material 3 Expressive
- **Status:** Accepted (Implementation Pending)
- **Evidence:** `minSdk = 31` and `targetSdk = 36` are already configured (`app/build.gradle.kts:14,246-247`), but UI currently uses static `Theme.kt` palettes and ad-hoc `BoxWithConstraints` checks.
- **Decision:**
  - Migrate progressively from static `PdfColors` to Material 3 Expressive tokens, dynamic color support (opt-in so PdfCraft brand remains primary), and `WindowSizeClass`-driven adaptive layouts (rail/dual-pane on tablets & foldables).
  - Expand emulator CI to test at minimum API 31, API 33, and API 36 (including tablet/large-screen configuration and 16 KB page-size alignment check for native `.so` libraries on Android 15+).

## ADR-005: ABI & Packaging Strategy for Google Play and F-Droid
- **Status:** Proposed (Needs Decision on `armeabi-v7a`)
- **Evidence:** Default `pdfcraft.abis=arm64-v8a,x86_64` (`gradle.properties:11`) omits `armeabi-v7a`. Version codes use `base * 10 + abi` (`app/build.gradle.kts:38-45`) specifically for F-Droid per-ABI APKs.
- **Decision:**
  - Keep per-ABI APK splitting with `arm64-v8a` as primary for both Play and F-Droid; explicitly decide whether legacy 32-bit `armeabi-v7a` devices require builds (cost: larger CI time and 32-bit memory limits for large PDFs).
  - Retain `vcsInfo.include = false`, `dependenciesInfo.includeInApk/Bundle = false`, and `--remap-path-prefix` for reproducible builds.
  - Evaluate keeping `ArtProfile` disabled on F-Droid reproducible builds vs enabling it only for Google Play AAB distribution if cold-start metrics justify the divergence.
  - Verify `aws-lc-rs` builds cleanly from source on F-Droid builders without prebuilt binaries (`prebuilt-nasm`).

## ADR-006: Strictly Offline AI & Model Delivery Strategy
- **Status:** Accepted (Implementation Pending)
- **Evidence:** OCR models (`text-detection.rten`, `text-recognition.rten`, CC-BY-SA-4.0) are currently **missing** from `assets/models/` despite docs stating they are committed. No generative/semantic offline AI runtime exists yet.
- **Decision:**
  - All AI features (OCR, future summarization, document Q&A, semantic search, translation) must execute **100% locally on-device** with zero cloud API calls or telemetry.
  - Separate **core APK size** from large model packs:
    - Small essential OCR models (~12 MB): commit SHA-256-verified `.rten` files with `ATTRIBUTION.toml` entries (or clearly document F-Droid inclusion) so Scan & OCR works out of the box offline.
    - Future larger AI models (hundreds of MB to GB): deliver as optional user-initiated, SHA-256-verified, open-licensed offline model packs stored in app storage, with hardware capability checks (RAM / NPU / CPU fallback) and explicit license attribution.
  - Never download models silently at build time (violates F-Droid reproducible build rules).

## ADR-007: Decompose `AppViewModel.kt` Gradually as Workstation Features Grow
- **Status:** Proposed
- **Evidence:** `AppViewModel.kt` exceeds 2,600 lines and coordinates viewer state, intents, printing, sharing, voice recording, forms, JavaScript, digital signing, camera scanning, and file conversion.
- **Decision:** Before adding offline AI or desktop-parity workstation tools (Compare, Redact UI, Preflight, Batch), extract cohesive feature controllers/repositories (`PrintController`, `SigningRepository`, `AiModelManager`, `OcrController`) behind unit-testable interfaces without doing a big-bang rewrite.

## ADR-008: Harden Temporary File, Intent & Keystore Boundaries
- **Status:** Accepted (P0/P1 Remediation)
- **Decision:**
  - Delete decrypted print copies (`unlockedCopy`) in `PrintDocumentAdapter.onFinish()` and sweep stale cache artifacts on startup.
  - Enforce an explicit `ACTION_VIEW` scheme allowlist (`http`, `https`, `mailto`, `tel`).
  - Add `POST_NOTIFICATIONS` runtime handling for `ReadAloudService`.
  - Validate canonical paths in `DigitalIds.kt` and plan Android Keystore / biometric protection for stored signing credentials.
  - Replace `SHA-1` thumbnail cache keys with `SHA-256`.

---

## ADR-009: Adapted Multi-Module Android Layout (Keep Rust at Repo Root)
- **Status:** Accepted
- **Decision:** Keep `crates/*` and `apps/pdfcraft-android/{src,bindgen}/` in place at repository root while splitting the Android project (`apps/pdfcraft-android/android/`) into `core:*`, `document:*`, `feature:*`, `ai:*`, `sync:*`, and `distribution:*` Gradle modules.
- **Consequences:** Preserves upstream `storytold/pdfcraft` sync compatibility and avoids breaking desktop Cargo builds while enforcing strict Android dependency boundaries and flavor isolation (`sync:webdav`, `ai:runtime-llama`).

## ADR-010: Capability-Driven `DocumentAdapter` & `ConversionRegistry`
- **Status:** Accepted
- **Decision:** Replace format-specific UI conditionals and hardcoded dropdowns with `DocumentAdapter` capabilities and a centralized `ConversionRegistry`.
- **Consequences:** Prevents broken UI promises like the audited `PDF → XLSX` and `Office → PDF` defects; makes adding `crates/office` or optional companion plugins transparent to UI features.

## ADR-011: Local Database — Room/SQLite + DataStore + Binary Vector Index
- **Status:** Accepted
- **Decision:** Adopt AndroidX Room (SQLite WAL, Apache-2.0) for structured metadata (`documents`, `bookmarks`, `reading_positions`, `sync_state`, `conflicts`, `ai_models`), Jetpack DataStore for small UI prefs, and compact binary flat/IVF files in Rust for local embeddings.
- **Consequences:** Replaces fragile ad-hoc JSON maps and URI-keyed recents/bookmarks with atomic transactions, indexed queries, and testable migrations while keeping zero heavyweight vector-DB dependencies.

## ADR-012: Isolated `:ai` Process & Safe-Format Manual Model Import
- **Status:** Accepted
- **Decision:** Run `llama.cpp` / `whisper.cpp` inside `android:process=":ai"` over AIDL + `ParcelFileDescriptor` streaming. Allow only manual SAF model import with SHA-256 checksums and safe format headers (`GGUF`, `RTEN`, Whisper magic; never `pickle`).
- **Consequences:** An OOM kill or native fault during LLM inference cannot crash an open PDF editing session. Base app keeps zero `INTERNET` permission and zero bundled LLM weight licensing risk.

## ADR-013: Bounded Conversion Pipeline & Explicit Truncation Warnings
- **Status:** Accepted
- **Decision:** Standardize every format conversion through a staged pipeline (`Validate → Ingest → Plan → Execute → Validate → Deliver → Cleanup`) with ZIP-ratio (`100:1`), XML-depth (`128`), and existing PDF form/image caps, surfacing `ConversionWarning` banners whenever content is omitted.
- **Consequences:** Protects devices from hostile OOXML/PDF resource exhaustion and gives users honest feedback on layout fidelity.

## ADR-014: Typed Hot-Path UniFFI Surface + Cooperative `JobToken` Cancellation
- **Status:** Accepted
- **Decision:** Keep generic `execute()` for the 71 long-tail automation tools while promoting hot/long-running operations (`cancel_job`, `export_document`, `office_convert_to_pdf`, `ocr_recognize_cancellable`) to typed UniFFI methods wrapped in `catch_unwind`.
- **Consequences:** Eliminates silent panics across FFI and allows users to cancel slow OCR/conversion jobs immediately.

## ADR-015: Dual-Flavor Release & Verification Architecture (`foss` / `play`)
- **Status:** Accepted
- **Decision:** Maintain a reproducible `foss` flavor (no `INTERNET` in default build, `ArtProfile` disabled, `vcsInfo`/`dependenciesInfo` stripped, unsigned APK output, per-ABI version codes) and an optional `play` flavor (AAB, optional `ArtProfile` for cold start). Gate releases on pinned Rust `1.95`, SHA-pinned actions, `cargo xtask deny`, API 31/33/36 + tablet emulator matrix, and 16 KB ELF page-size checks.
- **Consequences:** Satisfies both F-Droid reproducibility and Google Play performance/16 KB page-size mandates from one FOSS codebase.

## ADR-016: Incremental Strangler-Fig Migration Strategy
- **Status:** Accepted
- **Decision:** Never freeze features for a big-bang rewrite. Apply P0 security/truthfulness fixes directly on the current layout first, then extract `core:*` → `document:*` → `feature:*` one verified module per PR while keeping all existing PDF features and tests green.
- **Consequences:** Minimizes regression risk and keeps `android-port` continuously shippable.

