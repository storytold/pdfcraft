# PC-004 Gradle Integration Notes (`apps/pdfcraft-android/android/`)

This file documents the **minimal** Gradle additions needed to wire the new PC-004 foundation modules into the authoritative `android-port` checkout without introducing unnecessary dependencies (no Hilt, no Koin, no Navigation Compose bloat, no external image/DI frameworks).

## 1. `settings.gradle.kts` additions
```kotlin
include(
    ":core:model",
    ":core:common",
    ":core:security",
    ":core:storage",
    ":core:database",
    ":core:designsystem",
    ":core:bridge",
)
```

## 2. Minimal dependencies (`gradle/libs.versions.toml`)
Retain existing AGP `9.2.1`, Kotlin `2.3.21`, Compose BOM `2026.09.00`, `minSdk = 31`, `targetSdk = 36`, `compileSdk = 37`, and `applicationId = "io.github.dikshant363.pdfcraft"`.

Add **only**:
- **Room (Apache-2.0, KSP):** `androidx.room:room-runtime`, `androidx.room:room-ktx`, `ksp("androidx.room:room-compiler")`
- **WorkManager (Apache-2.0):** `androidx.work:work-runtime-ktx`
- **Lifecycle ViewModel (already in AndroidX):** `androidx.lifecycle:lifecycle-viewmodel-compose`

Explicitly **omitted**:
- Hilt / Dagger / Koin (replaced by constructor `AppContainer` DI matching existing `PdfcraftApplication`)
- `material3-window-size-class` (replaced by `computeWindowBucket(widthDp)` using `BoxWithConstraints`)
- `INTERNET` permission (remains absent in `foss` builds)

## 3. Existing Rust / UniFFI Integration
Implement `PdfBridgeGateway` inside `:core:bridge` as a thin wrapper around the existing generated `io.github.dikshant363.pdfcraft.core.MobileSession` (zero changes required to `crates/*` in PC-004).

## 4. Verification Commands (Run on Android/JDK 17 + Rust Host)
```bash
cd apps/pdfcraft-android/android
./gradlew :core:model:test :core:security:test :core:bridge:test :app:testDebugUnitTest
./gradlew :app:assembleDebug :app:lintDebug
```
