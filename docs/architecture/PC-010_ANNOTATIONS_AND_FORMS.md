# PC-010: Professional PDF Annotation and Form Tools

## 1. Summary

Implemented complete PDF annotation tools, AcroForm inspection/filling/export, a zero-`eval` sandboxed formula & validation evaluator, contextual annotation editing/undo/redo, and Android Kotlin sandbox policy parity.

## 2. Implemented Modules

| Area | Files |
| :--- | :--- |
| Shared types & persistence | `src/types.ts`, `src/lib/storage.ts` (backward-compatible optional `shapes`, `attachments`, `audioNotes`, `formValues`) |
| Safe JS sandbox | `src/forms/safeScriptSandbox.ts` (zero `eval`, zero `new Function`, bounded tokenizer + recursive-descent evaluator) |
| AcroForm model & validators | `src/forms/acroFormModel.ts` (validation rules, cycle-safe topological calculations, JSON export/import, attachment/audio validators) |
| Runtime-agnostic `pdf-lib` form engine | `src/lib/pdfFormCore.ts` (`inspectPdfFormsCore`, `fillAndExportPdfFormCore`, `createSampleAcroFormPdfCore`, XFA detector) |
| Extended PDF annotation export | `src/lib/pdfCore.ts` (`squiggly`, `rect`, `ellipse`, `line`, `arrow` with arrowhead, attachment pin + `pdf.attach`, audio note badge) |
| Viewer UI | `src/components/PdfPageFrame.tsx`, `src/components/AnnotationInspector.tsx`, `src/components/FormsPanel.tsx`, `src/components/PdfViewer.tsx`, `src/App.tsx` |
| Android Kotlin drop-in parity | `apps/pdfcraft-android/android/feature/forms/src/main/kotlin/.../FormSandboxPolicy.kt`, `src/test/.../FormSandboxPolicyTest.kt` (`NOT RUNNABLE` here) |
| Tests | `tests/pdfAnnotationsAndForms.test.ts` |

## 3. Supported Annotations

- **Text markups:** Highlight, Underline, Strikeout, Squiggly (SVG wavy path on screen, zigzag strokes on PDF export).
- **Sticky notes:** Pin placement, comment thread replies, editing, and deletion.
- **Free text:** Tap-to-place text annotations with color editing and deletion.
- **Ink drawing:** Freehand pointer strokes with color, width, opacity, selection, and deletion.
- **Shapes, arrows, and lines:** Rectangle, Ellipse, Line, and Arrow (with arrowhead markers on both SVG preview and PDF export).
- **File attachments:** Size-capped (`5 MiB`), filename-sanitized local attachments with download and `pdf.attach(...)` embedding on export.
- **Audio notes:** Optional `MediaRecorder` capture (when browser/microphone supports it) or audio file import (`8 MiB` cap, MIME allowlist), rendered with inline HTML5 `<audio controls>` playback.
- **Selection, editing & Undo/Redo:** Click any annotation in reading mode to open `AnnotationInspector` for color/width/opacity/text edits or deletion; every change commits to the undo/redo stack and IndexedDB.

## 4. Supported AcroForm & Sandbox Features

- Detects and edits standard **AcroForm** fields via `pdf-lib`: text (single-line & multiline), checkbox, radio group, dropdown, and option list.
- Declarative validation: `required`, `minLength`, `maxLength`, numeric `min`/`max`, regex `pattern`, and sandboxed `customScript`.
- Dependency-ordered calculations with circular dependency detection (`SUM`, `PROD`, `AVG`, `MIN`, `MAX`, `ABS`, `FLOOR`, `CEIL`, `ROUND`, `IF`, `CONCAT`, `LEN`, `LOWER`, `UPPER`, `TRIM`, `ISNUMBER`, `event.value`, `getField("name").value`).
- Portable JSON export/import (strips `__proto__`, `constructor`, `prototype`).
- **Export Filled Copy** (with optional flatten toggle) always writes a new copy and never silently overwrites the source document.
- **Zero-`eval` script isolation:** Hard limits (`2,048` chars, `256` tokens, `20` depth, `500` steps), explicit blocklist for `eval`, `Function`, `window`, `document`, `globalThis`, `fetch`, `XMLHttpRequest`, `localStorage`, `cookie`, `constructor`, `__proto__`, `prototype`, `setTimeout`, `import`, `process`, loops, semicolons, template literals, and bracket indexing.

## 5. Unsupported or Restricted PDF Features

1. **Adobe XFA (XML Forms Architecture):** Detected and flagged read-only; dynamic/static XFA layouts are not rendered or filled.
2. **Arbitrary Acrobat JavaScript DOM APIs:** `app.*`, `util.*`, `this.submitForm`, network calls, timers, DOM mutation, and unbounded loops are intentionally blocked by the sandbox.
3. **3D, RichMedia, and Flash/SWF annotations:** Not rendered or executed.
4. **Cryptographic digital signatures:** Visual signature stamping is supported, but PKCS#7/PAdES signing of AcroForm signature fields is not yet implemented.
5. **Audio codecs & recording:** In-browser recording requires microphone permission and `MediaRecorder` support; playback relies on browser HTML5 `<audio>` codec support.

## 6. Verification Results

- `compile_applet`: passed
- `lint_applet` (`tsc --noEmit`): passed
- `bun test`: **53 pass, 0 fail** across 6 test files (including `tests/pdfAnnotationsAndForms.test.ts`).
- Headless Chromium (`playwright-cli`): verified creating PDF, opening `Sample-Order-Form.pdf`, inspecting all 9 AcroForm fields, live calculation (`4 × 25 = 100`), email validation warning, blocked `fetch(...)` inside the **Sandbox** tab, desktop `1440×900` + mobile `390×844` toolbars (**0 console errors, 0 warnings**).
- Android Kotlin/Gradle tests (`FormSandboxPolicyTest.kt`) and upstream Rust tests (`crates/*`): **NOT RUNNABLE** in this web container (no JDK, Gradle, Android SDK, or Rust toolchain installed).
