# PdfCraft Android — Current Architecture

**Source Audited:** `https://github.com/dikshant363/pdfcraft-android` (`android-port` @ `8cd630a77f63afe150b1f53cf07d1d942758f4c6`)

---

## 1. Layered System Diagram (Android Target)

```text
┌──────────────────────────────────────────────────────────────────────┐
│                   Android Presentation Layer (Kotlin)                │
│  MainActivity.kt (singleTask, SAF/VIEW/SEND, PrintManager, intents)  │
│  53 main .kt files — Jetpack Compose + custom Theme.kt (Inter OFL)   │
│  HomeScreen / ViewerScreen / PagesScreen / ToolScreens / Sheets      │
│  ReadAloudService (foreground mediaPlayback) │ VoiceRecorder (WAV)   │
└──────────────────────────────────┬───────────────────────────────────┘
                                   │ StateFlow / Compose state / Channels
┌──────────────────────────────────▼───────────────────────────────────┐
│                    Application & Persistence Layer                   │
│  AppViewModel.kt (~2,600+ lines — central coordinator)               │
│  OpenDocument / ScanSession / ToolPrefs                              │
│  DocumentFiles (SAF + MediaStore) │ LocalFiles (SHA-1 thumbs cache)  │
│  RecentFiles / UserBookmarks (atomic .tmp rename)                    │
│  DigitalIds (filesDir/digital-ids/ + ids.json, no Keystore)          │
└──────────────────────────────────┬───────────────────────────────────┘
                                   │ Coroutine dispatchers (Engine.kt)
                                   │ • commands: IO.limitedParallelism(1)
                                   │ • renders:  Default.limitedParallelism(2)
                                   │ • thumbnails: Default.limitedParallelism(1)
┌──────────────────────────────────▼───────────────────────────────────┐
│                 FFI Boundary — UniFFI 0.32.2 + JNA 5.19.1            │
│  Generated package: io.github.dikshant363.pdfcraft.core              │
│  Native library: libpdfcraft_android.so (arm64-v8a, x86_64 default)  │
│  Exports: file_thumbnail, digital_id_info, engine_version,           │
│           init_logging, MobileSession (24+ methods)                  │
│  OCR env wiring: assets/models -> filesDir/models -> PDFCRAFT_MODELS │
└──────────────────────────────────┬───────────────────────────────────┘
                                   │ #![forbid(unsafe_code)]
┌──────────────────────────────────▼───────────────────────────────────┐
│            Rust Mobile Bridge (apps/pdfcraft-android/src/)           │
│  MobileSession {                                                     │
│    automation: Mutex<Automation>,                                    │
│    renderers:  Mutex<RendererCache>,   // RENDERERS_PER_DOC = 3      │
│    texts:      Mutex<HashMap<u64, TextCache>>,                       │
│  }                                                                   │
│  sound.rs (bounded WAV parser, catch_unwind guard)                   │
└──────────────────────────────────┬───────────────────────────────────┘
                                   │ Direct crate calls / JSON execute()
┌──────────────────────────────────▼───────────────────────────────────┐
│                 Shared Rust PDF Engine (33 workspace crates)         │
│  Orchestration:  pdfcraft-automation (dispatch.rs)                   │
│                  pdfcraft-engine (lifecycle, open, save, text, OCR)  │
│  Rendering:      pdfcraft-render (vendor/hayro*, vendor/vello_*)     │
│  Document Core:  cos, model, filters, fonts, content, geom, crypt    │
│  Authoring:      annot, edit, create, organize, optimize, export,    │
│                  redact, print, xfdf, a11y, measure, compare,        │
│                  preflight, audit                                    │
│  Forms & Script: forms, xfa, js (boa_engine 0.22.0 sandbox)          │
│  Crypto & Sign:  sign (aws-lc-rs 1.18.2, rsa 0.10.0-rc.18 verify)    │
│  OCR (Offline):  ocr (ocrs 0.13.1, rten 0.26.0 — models MISSING!)    │
└──────────────────────────────────────────────────────────────────────┘
```

---

## 2. Concurrency & Locking Model

1. **Android Kotlin dispatchers (`Engine.kt`):**
   - `commands` (`Dispatchers.IO.limitedParallelism(1)`): serializes document open, close, save, edit, tool execution, and text/query operations to avoid lock contention.
   - `renders` (`Dispatchers.Default.limitedParallelism(2)`): allows parallel page/tile rasterization.
   - `thumbnails` (`Dispatchers.Default.limitedParallelism(1)`): background thumbnail generation without starving active viewer renders.
2. **Rust bridge synchronization (`apps/pdfcraft-android/src/lib.rs`):**
   - Separate `Mutex` guards protect `Automation`, `RendererCache` (`RENDERERS_PER_DOC = 3`), and per-document `TextCache` so rendering does not unnecessarily stall on unrelated metadata lookups.

---

## 3. Build-Time Asset & Binding Pipeline (`app/build.gradle.kts`)

1. `cargoBuild<Variant>` (`CargoNdkBuild`, lines 68–102): runs `cargo ndk -t <abi> --platform 31 build --release --locked -p pdfcraft-android --lib` with `--remap-path-prefix` for reproducible panic paths, then deletes extra `.so` files leaving only `libpdfcraft_android.so`.
2. `uniffiBindgen<Variant>` (`UniffiBindgen`, lines 105–125): executes `pdfcraft-android-bindgen` in UniFFI library mode against the built `.so` to generate Kotlin bindings.
3. `pdfcraftResources<Variant>` (lines 354–363): copies `Inter-*.ttf` and `ai.storyteller.pdfcraft.png` from workspace `assets/`.
4. `pdfcraftLicences<Variant>` (lines 364–375): copies `OFL-Inter.txt`, `LICENSE-lucide.txt`, `OFL-DancingScript.txt`, and `LICENSE_FOXIT`. *(Missing `MPL-2.0` notice for UniFFI.)*
5. `lucideIcons<Variant>` (lines 155–216): parses `assets/icons/*.svg` into generated `LucideIcons.kt`.
6. `ocrModels<Variant>` (lines 223–237): copies `assets/models/*.rten` into APK assets **if present** — currently a silent no-op because `assets/models/` does not exist in `android-port`.

---

## 4. Storage Architecture

| Data Type | Location | Persistence / Protection |
| :--- | :--- | :--- |
| User PDFs | External (SAF URIs / MediaStore Downloads) | No storage permission; user-selected access only |
| Recent files / Bookmarks | `filesDir` JSON | Atomic `.tmp` + rename (`RecentFiles.kt`, `UserBookmarks.kt`) |
| Digital IDs (`.p12`/`.pfx`) | `filesDir/digital-ids/` + `ids.json` | App-private, `allowBackup="false"`, passwords not stored |
| OCR models (when present) | `filesDir/models/` (copied from APK `assets/models/`) | Passed to Rust via `Os.setenv("PDFCRAFT_MODELS", ...)` |
| Thumbnails / Share / Camera / Temp | `cacheDir/thumbs/`, `cacheDir/share/`, `cacheDir/camera/`, `cacheDir/out-*`, etc. | Only `share/` and `camera/` exposed via `FileProvider` (`file_paths.xml`) |

---

## 5. Relationship to Active Web Workspace (`/app/applet`)

Because this AI Studio container lacks Rust, JDK, Gradle, and Android SDK/NDK, `/app/applet` contains a **separate** React 18 + TypeScript + Vite web application (rendering via `pdfjs-dist` `4.10.38` and editing via `pdf-lib` `1.17.1`). That web port does **not** run the Rust engine, UniFFI bridge, or Android UI. All architectural target planning for PdfCraft Android must build on the upstream `android-port` architecture documented above.
