# PC-005: Premium PdfCraft User Experience

## Scope & Dual-Surface Delivery

Because this environment is a Node.js/Bun web workspace without JDK, Gradle, Android SDK/NDK, or Rust toolchains, PC-005 is delivered across two aligned surfaces:

1. **Live Web Companion (`src/`) — Built, linted, unit-tested, and browser-verified**
   - Upgraded Material 3 Expressive dual-theme tokens (`src/index.css`) with optical dark-mode spacing, `focus-visible` outlines, `tabular-nums`, and `prefers-reduced-motion`.
   - Adaptive shell (`src/components/AppShellNav.tsx`, `src/App.tsx`):
     - Phone (`<768px`): 5-tab bottom navigation (`Home`, `Documents`, `Create`, `Tools`, `Settings`) with `>=48px` hit targets.
     - Tablet / Desktop (`>=768px`): Persistent 88px Navigation Rail with bottom **Assistant** panel toggle.
   - Five destinations wired to real local state (`docs`, IndexedDB, `pdfEngine.ts`, `src/document/capabilities.ts`, `localStorage`):
     - `HomeView.tsx`: Welcome dashboard, quick actions, tool strip, pinned documents, collections with live counts, recent documents (grid/list + multi-select), real loading (`isImporting`), error (`importError` with retry/dismiss), and empty states.
     - `DocumentsView.tsx`: Two-pane library on `lg+` with real-time search, `All / Pinned / Collections` filter tabs, collection creation/deletion/assignment, sort (`Recent / Name / Size`), multi-select combine/delete, and contextual document inspector.
     - `CreateConvertView.tsx`: Real PDF creation/scanning/combining/image-to-PDF actions plus honest format capability matrix read directly from `src/document/capabilities.ts`.
     - `ToolsView.tsx`: Harmonized tool catalog with category filtering.
     - `SettingsView.tsx`: Theme (`System / Light / Dark`), reading/authoring preferences, local storage usage summary + clear library confirmation, keyboard shortcuts reference, and offline privacy statement.
   - `OfflineAiPanel.tsx`: Right-side draggable/keyboard-resizable (`260px`–`480px`) panel with honest offline model status (zero cloud AI, zero fake answers, zero automatic downloads).
   - Keyboard shortcuts (`1–5`, `/`, `N`, `Ctrl/Cmd+O`, `Esc`) and drag-and-drop file import overlay.
   - All pre-existing screens/modals (`BottomNav.tsx`, `FilesView.tsx`, `SearchView.tsx`, `ToolModals.tsx`, `OrganizeCropModals.tsx`, `SignatureModal.tsx`, `PdfViewer.tsx`) are preserved untouched.

2. **Android Kotlin / Compose Drop-in (`apps/pdfcraft-android/android/`) — Source complete, `NOT RUNNABLE` here**
   - `apps/pdfcraft-android/android/feature/experience/src/main/kotlin/io/github/dikshant363/pdfcraft/feature/experience/PdfCraftExperienceScreens.kt`: Phone 5-tab `NavigationBar`, Tablet `NavigationRail`, two-pane document library, large canvas + contextual edit panel + draggable resizable offline AI assistant panel, stylus pointer detection hook, Create/Convert honest catalog, Tools, Settings, and empty/loading/error states.
   - `apps/pdfcraft-android/android/app/src/androidTest/java/io/github/dikshant363/pdfcraft/Pc005ExperienceUiTest.kt`: Compose UI tests verifying phone 5-tab navigation, tablet rail + two-pane inspector + resizable AI panel, theme switching, and loading/error states.

## Verification Commands & Status

- Web TypeScript check & production build (`compile_applet` + `lint_applet`): Executed in this environment.
- PC-003 adapter unit tests (`bun test tests/documentAdapters.test.ts`): Executed in this environment.
- Live visual & DOM verification (`playwright-cli` on `http://localhost:3000`): Executed on desktop and phone viewports in this environment.
- Android Gradle / Compose UI tests (`Pc005ExperienceUiTest`): `NOT RUNNABLE` (no JDK / Android SDK / emulator in this container).
