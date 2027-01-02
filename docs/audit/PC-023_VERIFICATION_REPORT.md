# PC-023 Verification Report — Offline AI Assistant

**Date:** 2027-01-02  
**Milestone:** PC-023 — Build PdfCraft Offline AI Assistant (plus PC-022 integration seams)  
**Environment:** Web Companion (Node/Bun `v1.4.5`, Vite, headless Chromium via `playwright-cli`)  
**Next Milestone Started?** **No** (strictly held per verification instructions).

---

## 1. Files Inspected & Changed During Verification

### Hardened / Fixed in This Verification Pass
- `src/ai/promptGuard.ts` — Stripped zero-width & bidi smuggling Unicode (`\u200b-\u200f`, `\u202a-\u202e`, `\u2060-\u206f`, `\ufeff`) before injection regex matching and in `stripControlTokens()`; hardened `maskSensitiveValue(value, category)` so `api-secret` tokens and `password[:=]` values never expose leading/trailing secret characters.
- `src/ai/localRag.ts` — Fixed empty-string `allowedDocumentKey: ''` isolation check (`!== undefined && !== null` instead of truthiness).
- `src/ai/documentContextExtractor.ts` — Wired real PC-018 codecs (`odfCodec.ts`, `rtfCodec.ts`, `epubCodec.ts`, `structuredTextCodec.ts`) for `.odt`, `.ods`, `.odp`, `.epub`, `.rtf`, and `.xml`; added graceful fallback to pure-JS `extractComparableText` (`extractPdfTextFallback`) when `pdfPageExtractor` throws or returns empty offline (e.g., lazy `pdf.worker.mjs` unavailable).
- `src/ai/assistantEngine.ts` — Scanned `comparisonReport` `before`/`after` diff strings through `scanAndSanitizeDocumentText()` and merged findings into `injectionWarnings`.
- `src/components/OfflineAiPanel.tsx` — Added capture-phase `Escape` key handler with live viewport check (closes redaction confirmation dialog first, then mobile drawer) and aborted in-flight streams when switching task chips.
- `src/components/PdfViewer.tsx` — Moved the floating Page Jump & Zoom pill out of `scrollContainerRef` into the `relative` viewer container and changed `fixed right-4 bottom-[82px]` to `absolute right-4 bottom-3` so it never overlaps the right-hand Local AI Assistant panel.
- `src/App.tsx` — Hid the redundant floating `Assistant` toggle pill while `aiOpen` is `true`.
- `apps/pdfcraft-android/android/feature/assistant/OfflineAssistantPolicy.kt` — Mirrored invisible/bidi Unicode smuggling removal in `detectPromptInjection` and `sanitizeUntrustedText`.
- `apps/pdfcraft-android/android/feature/assistant/OfflineAssistantPolicyTest.kt` — Added `detectsZeroWidthUnicodeInjectionSmuggling()` JUnit test.
- `tests/offlineAiAssistant.test.ts` — Added 6 regression unit tests (zero-width Unicode injection smuggling, full secret/password masking, empty-string `allowedDocumentKey` isolation, prompt injection inside `compare` diffs, PC-018 `.rtf`/`.xml` extraction, and offline pure-JS PDF fallback).

### Reviewed PC-022 / PC-023 Scope (Unchanged)
- `src/ai/aiModelTypes.ts`, `src/ai/ggufValidator.ts`, `src/ai/modelCatalog.ts`, `src/ai/modelPipeline.ts`, `src/ai/aiModelStorageBridge.ts`
- `src/components/AiModelHubModal.tsx`, `src/components/ToolsView.tsx`
- `apps/pdfcraft-android/android/core/ai-models/AiModelManagerPolicy.kt` + `AiModelManagerPolicyTest.kt`

---

## 2. Requirements & Feature Verification

| Requirement | Status | Evidence |
| :--- | :--- | :--- |
| All 14 local document tasks (`ask`, `summarize`, `explain-paragraph`, `extract-entities`, `extract-tasks`, `study-notes`, `flashcards`, `quiz`, `translate`, `compare`, `explain-spreadsheet`, `semantic-search`, `draft-text`, `suggest-redactions`) | **Pass (Web)** | All 14 verified in `tests/offlineAiAssistant.test.ts` with `fetchCalls === 0`. |
| Local inference only / zero external network calls | **Pass (Web)** | `globalThis.fetch` throwing test passes; Chromium `setOffline(true)` run showed `externalReqs: []`. |
| Local embeddings & hybrid retrieval | **Pass (Web)** | Deterministic hashed word + char-3gram vector + BM25 retrieval in `localRag.ts`. |
| Document-level context isolation | **Pass (Web)** | Tested for cross-doc token leak (`doc-a` vs `doc-b`) and empty-string `allowedDocumentKey: ''`. |
| User-visible local model selection (PC-022) | **Pass (Web)** | Single `#pc-local-model-select` across desktop/tablet/phone; rejects missing or unhealthy models. |
| Token streaming & mid-stream cancellation | **Pass (Web)** | Verified progressive `onToken` callbacks and `AbortController` cancellation. |
| Context-length handling & `[S#]` citations | **Pass (Web)** | Token budget clamping + valid/invalid `[S#]` verifier tested. |
| Untrusted input framing & prompt-injection defense | **Pass (Web)** | Nonce fences, control-token neutralization, zero-width/bidi stripping, `compare` diff scanning, visible amber warning banner in Chromium. |
| Zero auto-modification / explicit confirmation | **Pass (Web)** | `requiresUserConfirmation: true`; masked redaction checklist opens `alertdialog` confirmation before clipboard copy; `Escape` closes dialog only. |
| Dependencies & licenses | **Pass** | Zero new npm dependencies added in PC-022/PC-023 (`bun audit`: `0` vulnerabilities across 179 packages). |
| Android 12+ compatibility (policy layer) | **Pass (Static) / Uncompiled** | `OfflineAssistantPolicy.kt` & `AiModelManagerPolicy.kt` use pure Kotlin stdlib only; zero API 33+ calls. |
| Phone & tablet behavior | **Pass (Web)** | Verified at `1440×900`, `768×1024`, and `390×844`: `0` overflow, `selectCount === 1`, clean overlay drawer, `Escape` closes mobile drawer. |

---

## 3. Tests & Builds Actually Executed

| Check | Command / Tool | Result |
| :--- | :--- | :--- |
| Full Web/TS unit & regression suite | `bun test` | **PASS — 163 pass, 0 fail, 594 `expect()` calls across 18 files (2.24s)** |
| Production Web build | `compile_applet` | **PASS — Build succeeded** |
| TypeScript static check | `lint_applet` (`tsc --noEmit`) | **PASS — 0 errors** |
| Dependency audit | `bun audit` | **PASS — 0 vulnerabilities across 179 packages** |
| Static security & offline grep | `grep` across `src/ai/`, `OfflineAiPanel.tsx`, `AiModelHubModal.tsx`, Kotlin policy files | **PASS — 0 `eval`/`innerHTML`/`dangerouslySetInnerHTML`/`XHR`/`WebSocket`/API key hits; 0 `fetch`/`http://` in PC-023 runtime** |
| Live Chromium offline verification | `playwright-cli` (`setOffline(true)`) with real generated `pdf-lib` PDF + synthetic GGUF v3 model | **PASS** — `askHasBudget: true`, `askHasCitation: true`, `askShowsInjectionBanner: true`, `hindiGlossVisible: true` (`बजट`), `translateShowsHonestLimit: true`, `passwordFullyMasked: true`, `passwordTailLeaked: false`, `apiKeyTailLeaked: false`, `alertDialogOpened: true`, `escapeClosedDialogOnly: true`, `escapeClosedMobileDrawer: true`, `floatingToggleHiddenWhenOpen: true`, `selectCountDesktop/Tablet/Phone: 1`, `desktop/tablet/phoneOverflow: false`, `externalReqs: []`, `consoleWarnings: []`, `pageErrors: []` |
| Android app build & Gradle unit/instrumentation tests | `./gradlew ...` | **NOT RUNNABLE** (`java`, `javac`, `gradle`, `adb` absent in container) |
| Rust workspace builds & tests | `cargo build` / `cargo test` | **NOT RUNNABLE** (`rustc`, `cargo` absent in container) |

---

## 4. Known Issues, Limitations & Risks

1. **Simulated offline `pdf.worker.mjs` console error (Web dev server):** When `setOffline(true)` is active before the lazy `pdf.worker.mjs` chunk has been fetched, Chromium logs 1 `Failed to load resource: net::ERR_INTERNET_DISCONNECTED` for `localhost:3000/node_modules/pdfjs-dist/build/pdf.worker.mjs?import`. **Mitigated for AI:** `documentContextExtractor.ts` automatically falls back to pure-JS `extractPdfTextFallback` and extracted `113/3264 tok` cleanly offline. Full cold-offline PDF canvas rendering still requires Service Worker / pre-cached worker assets.
2. **Web runtime vs. native `llama.cpp` inference:** On Web, outputs are grounded deterministically using the active PC-022 local model's context length, identity, and health status — real ARM64 GGUF neural generation and multilingual neural translation require native Android `llama.cpp` inside the isolated `:ai` process.
3. **Home `.txt` importer gap:** PdfCraft's primary home file importer rejects plain `.txt` files (`"pc023_sample.txt" is not supported yet`); PDF/Office/PC-018 extended formats import directly.
4. **AI Model Hub `Escape` key:** Pressing `Escape` inside `AiModelHubModal` did not dismiss the dialog during testing (closed via its `Close` button). Tracked as a small accessibility follow-up.
5. **PC-006 `searchPrivacy` exclusions in `semantic-search`:** `OfflineAiPanel` currently scans up to 12 non-trashed library documents during explicit `semantic-search`; wiring per-document `searchPrivacy` exclusions is tracked in the backlog.
6. **Android/Rust verification gap:** Kotlin policy files (`OfflineAssistantPolicy.kt`, `AiModelManagerPolicy.kt`) and their JUnit tests are uncompiled in this container; Kotlin package naming across feature directories also awaits Gradle unification.

---

## 5. Acceptance Verdict

**Meets PC-023 acceptance criteria for the Web Companion (PASS).**  
**Conditional / Pending CI for Android & Native Rust** until `./gradlew :feature:assistant:test`, `:app:assembleDebug`, Rust `crates/*` targets, and real-device `llama.cpp` `:ai` integration run on a toolchain-equipped host.
