# PC-019: On-Device Document Scanner

**Status:** Implemented & Verified on Web (`bun test` **126/126 pass**, `compile_applet` + `lint_applet` pass, headless Chromium desktop/tablet/phone verified). Android Kotlin policy mirror written (`NOT RUNNABLE` here due to missing JDK/Gradle).

## Architecture

Zero new npm dependencies and zero cloud scanning services. All capture, edge detection, perspective correction, illumination flattening, enhancement, and PDF generation run strictly on device.

| Module | Responsibility |
| :--- | :--- |
| `src/scanner/scannerModel.ts` | Runtime-agnostic presets (`Receipt`, `Notes`, `Book`, `Printed page`), normalized quad geometry (`clampQuad`, `isConvexQuad`, `orderQuadCorners`, `rotateQuad90CW`), camera permission error classifier, device compatibility evaluator, multi-page reorder/delete, pure RFC 4648 base64 decoder, and offline `pdf-lib` PDF builder (`auto`, `a4`, `letter`, `receipt` 80 mm roll). |
| `src/scanner/imageProcessing.ts` | Pure RGBA pixel-buffer CV pipeline: lighting/shadow/unevenness/blur diagnostics (`analyzeScanLighting`), hybrid Otsu bright-region + Sobel contour quad detection (`detectDocumentEdges`), exact 8×8 Gaussian-elimination planar homography unwarping with bilinear sampling (`warpPerspective`), lossless `0/90/180/270°` rotation, integral-image local illumination normalization, percentile stretch, unsharp mask, and Bradley–Roth adaptive B&W thresholding. |
| `src/scanner/canvasBridge.ts` | Thin browser wrapper supporting EXIF-oriented `createImageBitmap` gallery import (with `HTMLImageElement` fallback), safe max-dimension capping, video frame capture, and JPEG/PNG encoding. |
| `src/components/DocumentScannerWorkspace.tsx` | Full-screen responsive scanner workspace: live camera capture (facing-mode switch, torch toggle when supported, throttled SVG edge overlay, lighting hints), camera permission fallback with Retry + Gallery Import, interactive draggable 4-corner perspective crop overlay, Compare original/enhanced toggle, enhancement sliders, multi-page filmstrip (reorder/duplicate/delete/add), and direct Save to PdfCraft library. |
| `apps/pdfcraft-android/android/feature/scanner/` | Pure Kotlin policy mirror (`DocumentScannerPolicy.kt` + `DocumentScannerPolicyTest.kt`) keeping presets, quad convexity, rotation, device compatibility caps, camera states, and multi-page reorder rules aligned with Web. |
| `tests/documentScanner.test.ts` | Automated tests covering geometry, synthetic skewed/shadowed/low-light receipts/notes/books/printed pages, edge accuracy, perspective corner rectification, rotation round-trip, adaptive B&W shadow invariance, camera error mapping, compatibility tiers, and multi-page PDF output. |

## Document Presets

- **Receipt:** Adaptive B&W, high shadow removal (`88%`), sharp contrast (`35`), recommends `80 mm` receipt PDF width.
- **Notes:** Enhanced color mode, white-balance & ink preservation, recommends `A4`.
- **Book:** Grayscale with strong spine-shadow flattening (`82%`), recommends `A4`.
- **Printed page:** Enhanced crisp white background and legible typography, recommends `A4`.

## Camera Permission & Device Compatibility Handling

Explicit classification and offline fallback for `permission-denied`, `not-found`, `in-use`, `insecure-context`, `unsupported`, and `unknown` camera states. Low-memory devices (`<= 2 GB` RAM or `<= 2` cores) automatically cap capture dimensions at `1600 px` and throttle live edge detection to `650 ms` while keeping Gallery Import fully functional.

## Known Limitations

- Real mobile hardware camera focus, torch constraints, and CameraX/ML Kit parity on Android 12+ phones/tablets require an Android build/device host.
- Extreme curved book-spine dewarping (3D cylindrical unwarping) is approximated via 2D homography and illumination flattening; OCR/searchable text layer is not yet embedded during scan export.
- Extremely low-contrast white-on-white documents trigger the manual crop fallback (`DEFAULT_INSET_QUAD`) with an honest warning so users can drag corners cleanly.
