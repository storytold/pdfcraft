# Optional offline OCR for Windows x64

This package supplies Tesseract and its language data for computers where users cannot
install an OCR program. It uses the existing Tesseract engine selection. It does not change
the default engine, the language picker, or which languages the engine allows. The regular
package command and the nightly build do not request the extra files.

## Build

In a clean x64 w64devkit shell with PowerShell 7, CMake, Ninja, tar and network access,
use a new, private build directory outside the checkout. The builder checks the archives
and data against pinned SHA-256 digests before use. The language manifest can contain
more packs than a particular checkout needs. Only codes in LANGUAGE_CODES are staged.

```powershell
./packaging/windows/build-offline-ocr.ps1 -BuildDir C:\build\pdfcraft-ocr
```

In the normal Windows release environment with the font and translation checkouts,
use the payload produced by the trusted build above. Sign the helper first if required.
Packaging embeds its digest, so changing it after packaging invalidates the package.

```powershell
./packaging/windows/package.ps1 -Arch x64 -OfflineOcrDirectory C:\build\pdfcraft-ocr\payload
```

Both the portable ZIP and MSI carry the helper, models and notices under models.
The helper is a separate process with no curl, archive reader or external image codecs.
PdfCraft converts its own rendered page to grayscale PGM on white for this build.
The helper receives a fixed output option for TSV and the package data directory.
An explicitly configured external Tesseract still receives PNG and its usual data path.
Nothing is downloaded by PdfCraft at runtime.

## Verification

On a clean Windows x64 machine without Tesseract on PATH, inspect the program location
reported by ocr_status and the language packs listed by ocr_engines. Recognize a sample
page with the Tesseract engine. Try the MSI and portable ZIP separately. Check that a
modified helper fails verification and that an explicit external program still works.
Inspect the signatures and licence files before distribution.
