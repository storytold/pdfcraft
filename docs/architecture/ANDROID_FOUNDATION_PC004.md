# PC-004 — PdfCraft Android Foundation Upgrade

**Package Identity Preserved:** `io.github.dikshant363.pdfcraft`  
**Platform Targets:** Android 12+ (`minSdk = 31`, `targetSdk = 36`, `compileSdk = 37`), phones, foldables, and tablets  
**Rust Integration:** Existing `MobileSession` (UniFFI `0.32.2`) isolated strictly inside `:core:bridge`; zero rewrites to `crates/*`

> **Verification Honesty Note:** This sandbox contains Node.js/Bun/TypeScript only (`cargo`, `rustc`, `java`, `javac`, `gradle`, `adb`, and Android SDK/NDK are absent). The Kotlin/Compose source files and JVM unit tests below are complete drop-in foundation modules aligned with `MODULE_DEPENDENCY_GRAPH.md` and `ARCHITECTURE_DECISIONS.md`, but **Kotlin/Gradle compilation and Android runtime execution are `NOT RUNNABLE` in this container** and must be verified on a JDK 17 / Android SDK host.

---

## 1. Delivered Modules & Files

| Module | File | Responsibility |
| :--- | :--- | :--- |
| `:core:model` | `apps/pdfcraft-android/android/core/model/src/main/kotlin/io/github/dikshant363/pdfcraft/core/model/Model.kt` | Pure Kotlin `DocumentKey` (SHA-256), `DocumentFormat` (11 formats), `CapabilityCatalog`, `PdfCraftError`, `AppResult`, `ThemeMode`, `WindowBucket`, `SaveConflictPolicy`. |
| `:core:common` | `apps/pdfcraft-android/android/core/common/src/main/kotlin/io/github/dikshant363/pdfcraft/core/common/DispatchersAndJobs.kt` | `AppDispatchers` (`commands=1`, `renders=2`, `thumbnails=1`, `heavyWork=1`), `JobToken` / `CancellationController`, `JobProgress`, `BackgroundTaskScheduler`. |
| `:core:security` | `apps/pdfcraft-android/android/core/security/src/main/kotlin/io/github/dikshant363/pdfcraft/core/security/SecurityPrimitives.kt` | `PathGuard` (canonical + `File.separator`), `LinkRouter` (`http`/`https`/`mailto`/`tel` allowlist), `TempFileVault` (sensitive byte scrubbing + orphan sweep), `Sha256Hasher`. |
| `:core:storage` | `apps/pdfcraft-android/android/core/storage/src/main/kotlin/io/github/dikshant363/pdfcraft/core/storage/SafStorage.kt` | Zero-permission SAF ingestion (`.part` atomic staging + SHA-256), persistable URI permissions with read-only fallback, atomic writeback, `StorageNaming.buildConflictCopyName()`. |
| `:core:database` | `apps/pdfcraft-android/android/core/database/src/main/kotlin/io/github/dikshant363/pdfcraft/core/database/PdfCraftDatabase.kt` | Room SQLite WAL DB (`documents`, `bookmarks`, `reading_positions`, `sync_state`, `ai_models`), DAOs, `PreferencesRepository` (`StateFlow`). |
| `:core:designsystem` | `apps/pdfcraft-android/android/core/designsystem/src/main/kotlin/io/github/dikshant363/pdfcraft/core/designsystem/{Tokens,Theme,Components}.kt` | Material 3 Expressive tokens (spacing, radius, shapes, spring/reduced-motion specs, Inter-ready typography, Lucide icon enum, preserved tool hues), Dark/Light/System + opt-in Android 12+ Dynamic Color, accessible reusable components (`AdaptiveScaffoldShell`, `PdfCraftTopBar`, `PdfCraftSectionHeader`, `PdfCraftToolTile`, `PdfCraftErrorBanner`, `PdfCraftProgressCard`, `PdfCraftEmptyState`, `PdfCraftConfirmDialog`). |
| `:core:bridge` | `apps/pdfcraft-android/android/core/bridge/src/main/kotlin/io/github/dikshant363/pdfcraft/core/bridge/PdfBridge.kt` | Isolated `PdfBridgeGateway` seam around Rust `MobileSession`, typed `RustErrorMapper`, panic/cancellation-guarded `PdfEngineFacade`. |
| `:app` (DI / Nav / VM / Work) | `apps/pdfcraft-android/android/app/src/main/java/io/github/dikshant363/pdfcraft/{di/AppContainer.kt,navigation/PdfCraftNavigation.kt,work/DocumentWorkScheduler.kt,ui/foundation/AppShellState.kt,ui/foundation/PdfCraftFoundationRoot.kt}` | Manual constructor DI (`AppContainer`), type-safe `NavigationController` + `AppRoute`, UDF `AppShellViewModel` (`StateFlow` + `Channel`), offline-default `WorkManagerTaskScheduler`, responsive `PdfCraftFoundationRoot`. |
| Gradle guide | `apps/pdfcraft-android/android/PC004_GRADLE_INTEGRATION.md` | Minimal `settings.gradle.kts` and `libs.versions.toml` additions (no Hilt/Koin/window-size-class bloat). |

---

## 2. Requirements Coverage Matrix

| Requirement | Implementation | Verification Status |
| :--- | :--- | :--- |
| Kotlin & Jetpack Compose | All modules authored in idiomatic Kotlin + Compose M3 | Static review only (`NOT RUNNABLE`) |
| Material 3 Expressive | `PdfCraftShapes`, `PdfCraftMotion`, tonal containers, expressive radii & typography | Static review only (`NOT RUNNABLE`) |
| Android 12+ (`minSdk = 31`) | Opt-in `dynamicLightColorScheme`/`dynamicDarkColorScheme` gated by `SDK_INT >= S` | Static review only (`NOT RUNNABLE`) |
| Phone & Tablet Support | `AdaptiveScaffoldShell` (`COMPACT` bottom bar, `MEDIUM` rail, `EXPANDED` rail + docked inspector pane) | Unit test written for `computeWindowBucket` (`NOT RUNNABLE`) |
| Navigation Architecture | Sealed `AppRoute` + `NavigationController` back stack | Unit test written (`NOT RUNNABLE`) |
| ViewModels & `StateFlow` | `AppShellViewModel` (`StateFlow<AppShellUiState>` + `Channel<AppShellEffect>`) | Static review only (`NOT RUNNABLE`) |
| Consistent DI | Manual constructor `AppContainer` matching `PdfcraftApplication` (zero Hilt/Koin) | Static review only |
| Room Database | `PdfCraftDatabase` (SQLite WAL, 5 SHA-256-keyed entities, 5 DAOs) | Static review only (`NOT RUNNABLE`) |
| Android SAF | `SafStorageManager` with persistable read/write fallback, atomic `.part` ingest & write | Conflict naming unit test written (`NOT RUNNABLE`) |
| Background Tasks | `WorkManagerTaskScheduler` (`NetworkType.NOT_REQUIRED`, storage-not-low) + `CancellationController` | Cancellation/progress unit test written (`NOT RUNNABLE`) |
| Robust Error Handling | `PdfCraftError` sealed taxonomy + `AppResult` + `RustErrorMapper` + `PdfCraftErrorBanner` | Unit tests written (`NOT RUNNABLE`) |
| Accessibility | 48dp min touch targets, `heading()`, `Role.Button`, `LiveRegionMode.Polite`, `contentDescription`, reduced-motion detection | Static review only (`NOT RUNNABLE`) |
| Dark / Light / System Themes | `ThemeMode` + brand palettes matching `src/index.css` & `src/theme.ts` | Static review only (`NOT RUNNABLE`) |
| Package Identity & Rust Engine | Preserves `io.github.dikshant363.pdfcraft`; `crates/*` untouched; UniFFI isolated in `:core:bridge` | Static review only |

---

## 3. Unit Tests Added (`NOT RUNNABLE` in Node.js/Bun Sandbox)
- `core/model/src/test/.../CoreModelTest.kt` — SHA-256 `DocumentKey`, format detection, honest capability catalog, `AppResult`.
- `core/security/src/test/.../SecurityAndStorageTest.kt` — `PathGuard` traversal/sibling escape, `LinkRouter` allowlist, `TempFileVault` scrub/sweep, `Sha256Hasher`, conflict filename.
- `core/bridge/src/test/.../RustErrorMapperTest.kt` — Native error message & exception mapping.
- `app/src/test/.../NavigationAndFoundationTest.kt` — `NavigationController`, `computeWindowBucket`, `CancellationController`, `JobProgress`.

---

## 4. Known Gaps & Next Integration Steps
1. Run Gradle compilation, KSP Room schema export, and unit tests on a JDK 17 / Android SDK host using the commands in `apps/pdfcraft-android/android/PC004_GRADLE_INTEGRATION.md`.
2. Wire `PdfBridgeGateway` inside `:core:bridge` to the generated UniFFI `MobileSession` in `android-port`.
3. Wire `PdfCraftTaskWorker` to `AppContainer` task handlers (OCR, export, combine, compress, cache sweep, optional folder sync) and declare `POST_NOTIFICATIONS` runtime handling for foreground jobs on API 33+.
4. Wire `PdfCraftFoundationRoot` into `MainActivity.kt` gradually screen-by-screen per ADR-016 while preserving existing tests and features.
